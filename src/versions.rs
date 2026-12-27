//! The history of one file: every recorded change, and its versions.

use std::collections::HashMap;
use std::path::Path;

use jiff::Timestamp;

use crate::diff;
use crate::git::Repo;
use crate::history::Log;
use crate::record::{Actor, Change, Details, FileChange, FileState, Record, RecordId, Session};
use crate::root::Root;
use crate::show::{self, ShowError};
use crate::table::{self, Times, clean, reason, who, widest};
use crate::view::Row;

/// How much of a content ID is shown at least.
const SHORT: usize = 7;

/// One recorded change of the file.
#[derive(Debug, Clone)]
pub struct Entry<'a> {
    pub record: &'a Record,
    pub file: &'a FileChange,
    pub session: &'a Session,
    /// The line that changed it. An AI also edits files without one.
    pub command: Option<&'a str>,
    /// What trops did not see happen before this change.
    pub gap: Option<Gap<'a>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gap<'a> {
    /// The file was there before it was recorded for the first time.
    First(&'a FileState),
    /// The file was changed without trops. Nothing stands for no file.
    Outside {
        from: Option<&'a FileState>,
        to: Option<&'a FileState>,
    },
    /// The change before was recorded without the content, and this one shows
    /// it again. Nobody knows whether it changed in between.
    Content(&'a FileState),
}

/// One state of the file.
#[derive(Debug, Clone, Copy)]
pub struct Version<'a> {
    pub state: &'a FileState,
    /// Of the record that has it.
    pub time: Timestamp,
    /// Otherwise the file was already like this before that record.
    pub is_recorded: bool,
}

/// The changes of one file, the oldest one first.
#[derive(Debug, Default)]
pub struct History<'a> {
    pub entries: Vec<Entry<'a>>,
}

/// If the root is the one that recorded the log.
pub fn is_of(log: &Log, root: &Root) -> bool {
    is_session_of(&log.session, root)
}

pub fn is_session_of(session: &Session, root: &Root) -> bool {
    session.workspace.as_deref() == root.workspace.as_ref().map(AsRef::as_ref)
        && session.host == root.host.as_ref()
        && session.user == root.user
}

/// The last change of every file that this root recorded, by path.
pub fn last_of_each<'a>(logs: &'a [Log], root: &Root) -> HashMap<&'a str, Entry<'a>> {
    let mut files: HashMap<&str, Vec<Entry>> = HashMap::new();
    for log in logs.iter().filter(|log| is_of(log, root)) {
        for record in &log.records {
            if let Details::File(file) = &record.details {
                files.entry(&file.path).or_default().push(Entry {
                    record,
                    file,
                    session: &log.session,
                    command: None,
                    gap: None,
                });
            }
        }
    }
    let last = files.into_iter().filter_map(|(path, mut entries)| {
        put_in_order(&mut entries);
        Some((path, entries.pop()?))
    });
    last.collect()
}

fn put_in_order(entries: &mut [Entry]) {
    entries.sort_by_key(|entry| {
        let id = &entry.record.id;
        (entry.record.time, id.session.to_string(), id.number)
    });
    join_the_same_second(entries);
}

impl<'a> History<'a> {
    pub fn new(logs: &'a [Log], root: &Root, path: &Path) -> Self {
        let path = path.to_string_lossy();
        let mut entries = Vec::new();
        for log in logs.iter().filter(|log| is_of(log, root)) {
            let mut commands = HashMap::new();
            for record in &log.records {
                match &record.details {
                    Details::Command(command) => {
                        commands.insert(&record.id, command.command.as_str());
                    }
                    Details::File(file) if file.path == path => entries.push(Entry {
                        record,
                        file,
                        session: &log.session,
                        command: file.of.as_ref().and_then(|of| commands.get(of).copied()),
                        gap: None,
                    }),
                    _ => {}
                }
            }
        }
        put_in_order(&mut entries);

        let mut last: Option<&FileChange> = None;
        for entry in &mut entries {
            let now = entry.file.before.as_ref();
            entry.gap = match last {
                None => now.map(Gap::First),
                Some(last) if last.after.as_ref() == now => None,
                Some(last) if is_content_missing(last, entry.file) => {
                    now.filter(|now| now.blob.is_some()).map(Gap::Content)
                }
                Some(last) => Some(Gap::Outside {
                    from: last.after.as_ref(),
                    to: now,
                }),
            };
            last = Some(entry.file);
        }
        Self { entries }
    }

    /// Every state of the file that was seen, the oldest one first.
    pub fn versions(&self) -> impl Iterator<Item = Version<'a>> {
        self.entries.iter().flat_map(|entry| {
            let version = |state, is_recorded| Version {
                state,
                time: entry.record.time,
                is_recorded,
            };
            let gap = match entry.gap {
                Some(Gap::First(state) | Gap::Content(state)) => Some(state),
                Some(Gap::Outside { to, .. }) => to,
                None => None,
            };
            let gap = gap.map(|state| version(state, false));
            let after = entry.file.after.as_ref();
            [gap, after.map(|state| version(state, true))]
                .into_iter()
                .flatten()
        })
    }

    fn blobs(&self) -> impl Iterator<Item = &'a str> {
        self.versions()
            .filter_map(|version| version.state.blob.as_deref())
    }

    /// The newest version whose content ID starts with this text. Otherwise
    /// what it could be, which is nothing if there is no such version.
    pub fn find(&self, text: &str) -> Result<Version<'a>, Vec<&'a str>> {
        let mut found: Vec<Version> = self
            .versions()
            .filter(|version| {
                let blob = version.state.blob.as_deref();
                !text.is_empty() && blob.is_some_and(|blob| blob.starts_with(text))
            })
            .collect();
        let mut choices: Vec<&str> = found
            .iter()
            .filter_map(|version| version.state.blob.as_deref())
            .map(|blob| self.short(blob))
            .collect();
        choices.sort_unstable();
        choices.dedup();
        match found.pop() {
            Some(version) if choices.len() == 1 => Ok(version),
            _ => Err(choices),
        }
    }

    /// As short as possible, but different for each version of this file.
    pub fn short<'b>(&self, blob: &'b str) -> &'b str {
        let is_clear = |length: &usize| {
            let mut others = self.blobs().filter(|other| *other != blob);
            !others.any(|other| other.starts_with(&blob[..*length]))
        };
        let length = (SHORT..blob.len()).find(is_clear).unwrap_or(blob.len());
        &blob[..length]
    }

    fn version(&self, state: Option<&FileState>) -> String {
        let blob = state.and_then(|state| state.blob.as_deref());
        blob.map(|blob| self.short(blob)).unwrap_or_default().into()
    }
}

/// Whether the file is the same before a change as after the one before, except
/// that one of them has no content because the user does not want it.
fn is_content_missing(last: &FileChange, next: &FileChange) -> bool {
    let (Some(old), Some(new)) = (&last.after, &next.before) else {
        return false;
    };
    let is_missing = (old.blob.is_none() && last.content_not_wanted().is_some())
        || (new.blob.is_none() && next.content_not_wanted().is_some());
    let rest = |state: &FileState| FileState {
        blob: None,
        ..state.clone()
    };
    is_missing && rest(old) == rest(new)
}

/// The times have no parts of a second. If several sessions changed the file in
/// the same one, the versions tell which change came first.
fn join_the_same_second(entries: &mut [Entry]) {
    for index in 0..entries.len() {
        let (done, rest) = entries.split_at_mut(index);
        let same = rest.partition_point(|entry| entry.record.time == rest[0].record.time);
        let session = |place: usize| &rest[place].record.id.session;
        // Within one session, the order is known.
        let firsts: Vec<usize> = (0..same)
            .filter(|&place| (0..place).all(|before| session(before) != session(place)))
            .collect();
        let fits = |place: &usize| match done.last() {
            Some(last) => rest[*place].file.before == last.file.after,
            None => false,
        };
        // Otherwise one that does not go on from another change.
        let starts = |place: &usize| {
            (0..same).all(|other| {
                session(other) == session(*place)
                    || rest[other].file.after != rest[*place].file.before
            })
        };
        let next = firsts.iter().copied().find(fits);
        let next = next.or_else(|| firsts.iter().copied().find(starts));
        // A file that is created and removed goes round in a circle. It starts
        // without the file.
        let creates = |place: &usize| {
            rest[*place].file.before.is_none()
                && (0..same).any(|other| {
                    session(other) != session(*place)
                        && rest[other].file.before == rest[*place].file.after
                })
        };
        let next = next.or_else(|| firsts.iter().copied().find(creates));
        rest[..=next.unwrap_or(0)].rotate_right(1);
    }
}

/// The differences are only shown with a repository.
pub struct Diffs<'a> {
    pub repo: &'a Repo,
    pub style: &'a show::Style,
}

/// The history as a table. `shown` are the chosen records.
pub fn table(
    history: &History,
    shown: &[Row],
    style: &table::Style,
    diffs: Option<&Diffs>,
) -> Result<String, ShowError> {
    let ids: Vec<&RecordId> = shown.iter().map(|row| &row.record.id).collect();
    let entries = history.entries.iter();
    let entries: Vec<&Entry> = entries
        .filter(|entry| ids.contains(&&entry.record.id))
        .collect();
    let times: Vec<Timestamp> = entries.iter().map(|entry| entry.record.time).collect();
    let times = Times::new(&times, style);
    let is_near = ids
        .iter()
        .all(|id| Some(&id.session) == style.near.as_ref());
    let is_ai = |entry: &&Entry| entry.record.actor != Actor::Human;
    let has_ai = entries.iter().any(is_ai);

    let mut lines: Vec<Vec<String>> = Vec::new();
    let mut texts = Vec::new();
    for entry in &entries {
        if let Some(gap) = &entry.gap {
            let (state, what) = match *gap {
                Gap::First(state) => (Some(state), "(before the first record)"),
                Gap::Content(state) => (Some(state), "(before, with its content)"),
                Gap::Outside { to: None, .. } => (None, "(deleted outside trops)"),
                Gap::Outside { from: None, to } => (to, "(created outside trops)"),
                Gap::Outside { to, .. } => (to, "(changed outside trops)"),
            };
            let about = match *gap {
                Gap::Outside { from, to } => metadata(from, to),
                Gap::First(_) | Gap::Content(_) => String::new(),
            };
            let empty = String::new;
            let version = history.version(state);
            lines.push(vec![empty(), empty(), version, about, empty(), what.into()]);
            texts.push(match (diffs, *gap) {
                (Some(diffs), Gap::Outside { from, to }) => diffs.between(from, to)?,
                _ => String::new(),
            });
        }
        // As in `trops log`, the files have the ID of their command.
        let id = entry.file.of.as_ref().unwrap_or(&entry.record.id);
        lines.push(vec![
            times.show(entry.record.time),
            match is_near {
                true => id.number.to_string(),
                false => id.to_string(),
            },
            history.version(entry.file.after.as_ref()),
            change(entry.file),
            match &entry.record.actor {
                _ if !has_ai => String::new(),
                actor => clean(who(actor)),
            },
            clean(entry.command.unwrap_or("(file)")),
        ]);
        texts.push(match diffs {
            Some(diffs) => diffs.style.diff(&show::file_diff(entry.file, diffs.repo)?),
            None => String::new(),
        });
    }

    let mut heads = vec!["TIME", "ID", "VERSION", "CHANGE", "BY", "COMMAND"];
    for column in (0..heads.len() - 1).rev() {
        if lines.iter().all(|line| line[column].is_empty()) {
            heads.remove(column);
            for line in &mut lines {
                line.remove(column);
            }
        }
    }
    let widths: Vec<usize> = (0..heads.len() - 1)
        .map(|column| {
            let cells: Vec<String> = lines.iter().map(|line| line[column].clone()).collect();
            widest(heads[column], &cells)
        })
        .collect();
    Ok(table::lines(&heads, &lines, &widths, style.width, &texts))
}

/// Such as `modified, 0644 -> 0600`.
fn change(file: &FileChange) -> String {
    let mut text = file.change.to_string();
    if let Some(skipped) = &file.skipped {
        text += &reason(skipped);
    }
    if file.change == Change::Modified {
        let more = metadata(file.before.as_ref(), file.after.as_ref());
        if !more.is_empty() {
            text += &format!(", {more}");
        }
    }
    text
}

/// What is different apart from the content.
pub(crate) fn metadata(from: Option<&FileState>, to: Option<&FileState>) -> String {
    let (Some(from), Some(to)) = (from, to) else {
        return String::new();
    };
    let who = |state: &FileState| format!("{}:{}", state.owner, state.group);
    let mut parts = Vec::new();
    for (from, to) in [(who(from), who(to)), (from.mode.clone(), to.mode.clone())] {
        if from != to {
            parts.push(format!("{from} -> {to}"));
        }
    }
    parts.join(", ")
}

impl Diffs<'_> {
    fn between(
        &self,
        from: Option<&FileState>,
        to: Option<&FileState>,
    ) -> Result<String, ShowError> {
        let content = |state: Option<&FileState>| match state {
            None => Ok(Some(Vec::new())),
            Some(state) => {
                let blob = state.blob.as_deref();
                blob.map(|blob| self.repo.content(blob)).transpose()
            }
        };
        Ok(match (content(from)?, content(to)?) {
            (Some(from), Some(to)) => self.style.diff(&diff::unified(&from, &to)),
            _ => String::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log(session: &str, changes: &[(&str, &str)]) -> Log {
        let line = |number: usize, rest: String| {
            let line = format!(
                r#"{{"v":1,"id":"{session}-{number}","time":"2026-12-24T10:00:00Z","actor":{{"type":"human"}},"tags":[],{rest}}}"#
            );
            serde_json::from_str(&line).unwrap()
        };
        let start =
            r#""kind":"session","host":"host1","workspace":null,"user":"user1","parent":null"#;
        let mut records = vec![line(1, start.to_owned())];
        for (index, (from, to)) in changes.iter().enumerate() {
            // An empty one stands for no file.
            let state = |blob: &str| match blob {
                "" => "null".to_owned(),
                _ => {
                    format!(r#"{{"blob":"{blob}","owner":"user1","group":"user1","mode":"0644"}}"#)
                }
            };
            let (from, to) = (state(from), state(to));
            let rest = format!(
                r#""kind":"file","path":"/f","change":"modified","before":{from},"after":{to}"#
            );
            records.push(line(index + 2, rest));
        }
        Log::new(records, Vec::new()).unwrap()
    }

    #[test]
    fn changes_of_the_same_second_are_in_order() {
        let root: Root =
            serde_json::from_str(r#"{"host":"host1","user":"user1","workspace":null}"#).unwrap();
        // The names of the sessions must not matter.
        for names in [
            ["aaaa", "bbbb", "cccc"],
            ["cccc", "bbbb", "aaaa"],
            ["bbbb", "cccc", "aaaa"],
        ] {
            let logs = [
                log(names[0], &[("1", "2"), ("3", "4")]),
                log(names[1], &[("2", "3")]),
                log(names[2], &[("4", "5"), ("5", "6")]),
            ];
            let history = History::new(&logs, &root, Path::new("/f"));
            let after = history
                .versions()
                .map(|version| version.state.blob.as_deref());
            let after: Vec<&str> = after.flatten().collect();
            assert_eq!(after, ["1", "2", "3", "4", "5", "6"], "{names:?}");
        }
    }

    #[test]
    fn a_file_is_created_before_it_is_removed() {
        let root: Root =
            serde_json::from_str(r#"{"host":"host1","user":"user1","workspace":null}"#).unwrap();
        let (created, removed, again) = (("", "1"), ("1", ""), ("", "2"));
        for (changes, expected) in [
            (&[created, removed][..], &["1", ""][..]),
            (&[created, removed, again], &["1", "", "2"]),
            // Here the file was there before.
            (&[removed, again], &["", "2"]),
        ] {
            // The names of the sessions must not matter.
            for names in [["aaaa", "bbbb", "cccc"], ["cccc", "bbbb", "aaaa"]] {
                let logs: Vec<Log> = changes
                    .iter()
                    .zip(names)
                    .map(|(change, name)| log(name, &[*change]))
                    .collect();
                let after = |entry: &Entry| {
                    let state = entry.file.after.as_ref();
                    state
                        .and_then(|state| state.blob.clone())
                        .unwrap_or_default()
                };
                let history = History::new(&logs, &root, Path::new("/f"));
                let found: Vec<String> = history.entries.iter().map(after).collect();
                assert_eq!(found, expected, "{names:?}");
                let last = last_of_each(&logs, &root);
                assert_eq!(after(&last["/f"]), *expected.last().unwrap());
            }
        }
    }
}
