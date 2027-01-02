//! The history of one file: every recorded change, and its versions.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use jiff::{SignedDuration, Timestamp};

use crate::config::TropsDir;
use crate::diff;
use crate::git::Repo;
use crate::history::Log;
use crate::record::{
    Actor, Change, Command, Details, FileChange, FileState, Record, RecordId, Session,
};
use crate::root::Root;
use crate::show::{self, ShowError};
use crate::table::{self, Lines, Times, clean, has_users, name, reason, who, widest};
use crate::view::{self, Row};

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
    /// The same change, as it was recorded with other commands that ran at the
    /// same time.
    pub also: Vec<Entry<'a>>,
    /// When the command started, if it is known, and when it was recorded.
    ran: Option<(Option<Timestamp>, Timestamp)>,
}

impl<'a> Entry<'a> {
    /// `command` is the record of the command, if the change has one.
    pub(crate) fn new(
        record: &'a Record,
        file: &'a FileChange,
        session: &'a Session,
        command: Option<&'a Record>,
    ) -> Self {
        let details = command.and_then(|record| match &record.details {
            Details::Command(command) => Some((command, record.time)),
            _ => None,
        });
        Self {
            record,
            file,
            session,
            command: details.map(|(command, _)| command.command.as_str()),
            gap: None,
            also: Vec::new(),
            ran: details.map(|(command, time)| (start_of(command, time), time)),
        }
    }

    fn is_during(&self) -> bool {
        self.file.found.is_some()
    }

    /// Someone else recorded the change first. This one has the time from there,
    /// which is before the end of its own command.
    fn is_repeated(&self) -> bool {
        self.is_during() && self.ran.is_some_and(|(_, end)| self.record.time < end)
    }

    /// Whether its command was already running when the other change was recorded.
    fn overlaps(&self, earlier: &Entry) -> bool {
        let start = self.ran.and_then(|(start, _)| start);
        let start = start.and_then(|start| start.checked_sub(INEXACT).ok());
        start.is_some_and(|start| start <= earlier.record.time)
    }

    /// Whether this is the same change as the earlier one, or one just after it.
    fn is_same_change(&self, earlier: &Entry, is_next: bool) -> bool {
        if self.file.of == earlier.file.of || self.file.after != earlier.file.after {
            return false;
        }
        // Whoever repeats a change gives it the same time.
        let is_repeated = self.record.time == earlier.record.time;
        let is_next = is_next && self.file.before == earlier.file.before && self.overlaps(earlier);
        (is_repeated || is_next) && (self.is_during() || earlier.is_during())
    }

    /// Takes in the same change. One that names the file says more, then the one
    /// that was recorded first, and then the one that ran for longer.
    fn join(&mut self, mut other: Self) {
        let order = |entry: &Self| {
            let start = entry.ran.and_then(|(start, _)| start);
            let start = start.unwrap_or(Timestamp::MAX);
            (entry.is_during(), entry.is_repeated(), start)
        };
        if order(&other) < order(self) {
            std::mem::swap(self, &mut other);
        }
        let also = std::mem::take(&mut other.also);
        self.also.push(other);
        self.also.extend(also);
    }

    /// All records of this change.
    pub fn records(&self) -> impl Iterator<Item = &'a Record> {
        std::iter::once(self.record).chain(self.also.iter().map(|entry| entry.record))
    }

    /// As in `trops log`, the files have the ID of their command.
    pub fn shown_id(&self) -> &'a RecordId {
        self.file.of.as_ref().unwrap_or(&self.record.id)
    }
}

/// The duration was not measured exactly everywhere.
pub(crate) const INEXACT: SignedDuration = SignedDuration::from_secs(1);

/// When the command started, if its duration is known.
pub(crate) fn start_of(command: &Command, end: Timestamp) -> Option<Timestamp> {
    let ms = i64::try_from(command.ms?).ok()?;
    end.checked_sub(SignedDuration::from_millis(ms)).ok()
}

/// Joins the records of the same change by several commands. They are in order.
pub(crate) fn join_same_changes(entries: Vec<Entry>) -> Vec<Entry> {
    let mut joined: Vec<Entry> = Vec::new();
    for entry in entries {
        let time = entry.record.time;
        let last = joined.len().checked_sub(1);
        let same = (0..joined.len())
            .rev()
            .take_while(|&place| Some(place) == last || joined[place].record.time == time)
            .find(|&place| {
                let earlier = &joined[place];
                let is_known = earlier.also.iter().any(|e| e.file.of == entry.file.of);
                !is_known && entry.is_same_change(earlier, Some(place) == last)
            });
        match same {
            Some(place) => joined[place].join(entry),
            None => joined.push(entry),
        }
    }
    joined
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

impl Gap<'_> {
    fn what(&self) -> &'static str {
        match self {
            Self::First(_) => "before the first record",
            Self::Content(_) => "before, with its content",
            Self::Outside { to: None, .. } => "deleted outside trops",
            Self::Outside { from: None, .. } => "created outside trops",
            Self::Outside { .. } => "changed outside trops",
        }
    }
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
                let entry = Entry::new(record, file, &log.session, None);
                files.entry(&file.path).or_default().push(entry);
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

/// The changes of this file in some of the logs, in order.
fn entries<'a>(
    logs: &'a [Log],
    path: &Path,
    is_wanted: impl Fn(&Session) -> bool,
) -> Vec<Entry<'a>> {
    let path = path.to_string_lossy();
    let mut entries = Vec::new();
    for log in logs.iter().filter(|log| is_wanted(&log.session)) {
        let mut commands = HashMap::new();
        for record in &log.records {
            match &record.details {
                Details::Command(_) => {
                    commands.insert(&record.id, record);
                }
                Details::File(file) if file.path == path => {
                    let command = file.of.as_ref().and_then(|of| commands.get(of).copied());
                    entries.push(Entry::new(record, file, &log.session, command));
                }
                _ => {}
            }
        }
    }
    put_in_order(&mut entries);
    join_same_changes(entries)
}

/// Whether the command of this change saw the file as it was before one of the
/// earlier changes, which were recorded while it ran. Then nothing is missing
/// between them.
fn is_around(entry: &Entry, earlier: &[Entry]) -> bool {
    let while_it_ran = earlier.iter().rev().take_while(|e| entry.overlaps(e));
    let mut same_before = while_it_ran.filter(|e| e.file.before == entry.file.before);
    same_before.any(|earlier| entry.is_during() || earlier.is_during())
}

/// Nothing inside stands for no file.
type State<'a> = Option<&'a FileState>;

/// The longest row of changes where each one goes on from the one before. If a
/// start or an end is given, it has to fit exactly.
fn chain<'a>(
    changes: &[Entry<'a>],
    from: Option<State<'a>>,
    to: Option<State<'a>>,
) -> Vec<Entry<'a>> {
    // With only one end, a file without its content is too little to go by.
    let is_open = from.is_none() || to.is_none();
    let is_clear = |state: State| !is_open || state.is_none_or(|state| state.blob.is_some());
    // The number of changes up to a state, and the last one of them.
    let mut best: HashMap<State, (usize, usize)> = HashMap::new();
    let mut before = vec![None; changes.len()];
    for (index, entry) in changes.iter().enumerate() {
        let (old, new) = (entry.file.before.as_ref(), entry.file.after.as_ref());
        // Someone only recorded the file. This is not a change.
        if entry.file.change == Change::Added || !is_clear(old) || !is_clear(new) {
            continue;
        }
        let length = match best.get(&old) {
            Some(&(length, last)) => {
                before[index] = Some(last);
                length
            }
            None if from.is_none_or(|from| from == old) => 0,
            None => continue,
        };
        if best.get(&new).is_none_or(|(known, _)| *known <= length + 1) {
            best.insert(new, (length + 1, index));
        }
    }
    let end = match to {
        Some(to) => best.get(&to),
        None => best.values().max(),
    };
    let mut next = end.map(|(_, index)| *index);
    let mut found = Vec::new();
    while let Some(index) = next {
        found.push(changes[index].clone());
        next = before[index];
    }
    found.reverse();
    found
}

impl<'a> History<'a> {
    /// What this root recorded itself.
    pub fn new(logs: &'a [Log], root: &Root, path: &Path) -> Self {
        let mut entries = entries(logs, path, |session| is_session_of(session, root));

        let mut last: Option<&FileChange> = None;
        for index in 0..entries.len() {
            let (earlier, rest) = entries.split_at_mut(index);
            let entry = &mut rest[0];
            let now = entry.file.before.as_ref();
            entry.gap = match last {
                None => now.map(Gap::First),
                Some(last) if last.after.as_ref() == now => None,
                Some(_) if is_around(entry, earlier) => None,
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

    /// Also what other users and workspaces of the same host recorded, where it
    /// goes on from what this root knows. Another machine can have the same
    /// name, so changes that do not fit are left out.
    pub fn with_others(logs: &'a [Log], root: &Root, path: &Path) -> Self {
        let mut own = Self::new(logs, root, path).entries;
        if own.is_empty() {
            return Self::default();
        }
        let mut others = entries(logs, path, |session| {
            session.host == root.host.as_ref() && !is_session_of(session, root)
        });
        join_others(&mut own, &mut others);
        let (Some(first), Some(last)) = (own.first(), own.last()) else {
            return Self::default();
        };
        // Each one is taken only once.
        let mut take = |times: (Option<Timestamp>, Option<Timestamp>), from, to| {
            let is_between = |entry: &&Entry| {
                let time = entry.record.time;
                times.0.is_none_or(|start| start <= time) && times.1.is_none_or(|end| time <= end)
            };
            let changes: Vec<Entry> = others.iter().filter(is_between).cloned().collect();
            let found = chain(&changes, from, to);
            let ids: HashSet<&RecordId> = found.iter().map(|entry| &entry.record.id).collect();
            others.retain(|entry| !ids.contains(&entry.record.id));
            found
        };

        let mut entries: Vec<Entry> = Vec::new();
        for entry in &own {
            let now = Some(entry.record.time);
            let mut entry = entry.clone();
            let found = match entry.gap {
                Some(Gap::First(state)) => take((None, now), None, Some(Some(state))),
                None if entries.is_empty() && first.file.change == Change::Added => {
                    take((None, now), None, Some(first.file.after.as_ref()))
                }
                Some(Gap::Outside { from, to }) => {
                    let start = entries.last().map(|last| last.record.time);
                    take((start, now), Some(from), Some(to))
                }
                Some(Gap::Content(_)) | None => Vec::new(),
            };
            if !found.is_empty() {
                entry.gap = None;
            }
            entries.extend(found);
            entries.push(entry);
        }
        let end = Some(last.file.after.as_ref());
        entries.extend(take((Some(last.record.time), None), end, None));
        // The first one may be that of someone else now.
        if let Some(first) = entries.first_mut() {
            first.gap = first.file.before.as_ref().map(Gap::First);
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

/// A change that another user or workspace has found at the same time is not one
/// more. It goes to the own one.
fn join_others<'a>(own: &mut [Entry<'a>], others: &mut Vec<Entry<'a>>) {
    for other in std::mem::take(others) {
        let same = own.iter_mut().find(|own| {
            own.file.before == other.file.before
                && own.file.after == other.file.after
                && (own.is_during() || other.is_during())
                && own.overlaps(&other)
                && other.overlaps(own)
        });
        match same {
            Some(own) => {
                let gap = own.gap.take();
                own.join(other);
                own.gap = gap;
            }
            None => others.push(other),
        }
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

/// Records of versions up to 1.0.0-alpha.14 have whole seconds. If several
/// sessions changed the file at the same time, the versions tell which change
/// came first.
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

/// The history of the file, usually that of one root, and which of its changes are shown.
pub struct Part<'h, 'a> {
    /// Said on each line, if it is not empty.
    pub name: String,
    pub history: &'h History<'a>,
    pub rows: &'h [Row<'a>],
}

/// A line of the history: a recorded change, or what trops did not see before
/// it.
#[derive(Debug, Clone, Copy)]
pub struct Step<'h, 'a> {
    history: &'h History<'a>,
    /// Its place in the history.
    index: usize,
    gap: Option<Gap<'a>>,
    /// The same change with another command, by its place there.
    also: Option<usize>,
}

impl<'h, 'a> Step<'h, 'a> {
    fn entry(&self) -> &'h Entry<'a> {
        let entry = &self.history.entries[self.index];
        self.also.map_or(entry, |also| &entry.also[also])
    }
}

struct Columns<'h, 'a> {
    heads: Vec<&'static str>,
    lines: Vec<Vec<String>>,
    widths: Vec<usize>,
    /// What each line is about.
    steps: Vec<Step<'h, 'a>>,
}

fn columns<'h, 'a>(parts: &[Part<'h, 'a>], style: &table::Style) -> Columns<'h, 'a> {
    let mut found = Vec::new();
    for part in parts {
        let ids: HashSet<&RecordId> = part.rows.iter().map(|row| &row.record.id).collect();
        let entries = part.history.entries.iter().enumerate();
        let entries = entries.filter(|(_, entry)| ids.contains(&entry.record.id));
        found.extend(entries.map(|(index, entry)| (part, index, entry)));
    }
    let times: Vec<Timestamp> = found.iter().map(|(.., entry)| entry.record.time).collect();
    let times = Times::new(&times, style);
    let is_near = found
        .iter()
        .flat_map(|(.., entry)| entry.records())
        .all(|record| Some(&record.id.session) == style.near.as_ref());
    let sessions = found.iter().flat_map(|(.., entry)| {
        let also = entry.also.iter().map(|entry| entry.session);
        std::iter::once(entry.session).chain(also)
    });
    let users = has_users(sessions);
    let has_names = users
        || found
            .iter()
            .flat_map(|(.., entry)| entry.records())
            .any(|record| record.actor != Actor::Human);

    let mut lines: Vec<Vec<String>> = Vec::new();
    let mut steps = Vec::new();
    for (part, index, entry) in found {
        let history = part.history;
        let step = |gap| Step {
            history,
            index,
            gap,
            also: None,
        };
        if let Some(gap) = entry.gap {
            let state = match gap {
                Gap::First(state) | Gap::Content(state) => Some(state),
                Gap::Outside { to, .. } => to,
            };
            let about = match gap {
                Gap::Outside { from, to } => clean(&metadata(from, to)),
                Gap::First(_) | Gap::Content(_) => String::new(),
            };
            let empty = String::new;
            lines.push(vec![
                part.name.clone(),
                empty(),
                empty(),
                history.version(state),
                about,
                empty(),
                format!("({})", gap.what()),
            ]);
            steps.push(step(Some(gap)));
        }
        let mut line = |entry: &Entry, [time, version, change]: [String; 3]| {
            let id = entry.shown_id();
            lines.push(vec![
                part.name.clone(),
                time,
                match is_near {
                    true => id.number.to_string(),
                    false => id.to_string(),
                },
                version,
                change,
                match has_names {
                    true => clean(&name(&entry.record.actor, entry.session, users)),
                    false => String::new(),
                },
                clean(entry.command.unwrap_or("(file)")),
            ]);
        };
        let version = history.version(entry.file.after.as_ref());
        let time = times.show(entry.record.time);
        line(entry, [time, version, clean(&change(entry.file))]);
        steps.push(step(None));
        for (also, entry) in entry.also.iter().enumerate() {
            line(entry, ["", "", "the same change"].map(str::to_owned));
            steps.push(Step {
                also: Some(also),
                ..step(None)
            });
        }
    }

    let mut heads = vec![
        "RECORDS OF",
        "TIME",
        "ID",
        "VERSION",
        "CHANGE",
        "BY",
        "COMMAND",
    ];
    for column in (0..heads.len() - 1).rev() {
        if lines.iter().all(|line| line[column].is_empty()) {
            heads.remove(column);
            for line in &mut lines {
                line.remove(column);
            }
        }
    }
    let widths = (0..heads.len() - 1).map(|column| {
        let cells: Vec<String> = lines.iter().map(|line| line[column].clone()).collect();
        widest(heads[column], &cells)
    });
    Columns {
        widths: widths.collect(),
        heads,
        lines,
        steps,
    }
}

/// The history as a table.
pub fn table(part: Part, style: &table::Style, diffs: Option<&Diffs>) -> Result<String, ShowError> {
    let columns = columns(&[part], style);
    let text = |step: &Step| match (diffs, step.gap) {
        (None, _) => Ok(String::new()),
        (Some(_), None) if step.also.is_some() => Ok(String::new()),
        (Some(diffs), None) => {
            let diff = show::file_diff(step.entry().file, diffs.repo)?;
            Ok(diffs.style.diff(&diff))
        }
        (Some(diffs), Some(Gap::Outside { from, to })) => diffs.between(from, to),
        (Some(_), Some(Gap::First(_) | Gap::Content(_))) => Ok(String::new()),
    };
    let texts: Result<Vec<String>, ShowError> = columns.steps.iter().map(text).collect();
    let (heads, widths) = (&columns.heads, &columns.widths);
    Ok(table::lines(
        heads,
        &columns.lines,
        widths,
        style.width,
        &texts?,
    ))
}

/// The same lines for a list where the user chooses one, and what each of them
/// is about.
pub fn lines_to_choose<'h, 'a>(
    parts: &[Part<'h, 'a>],
    style: &table::Style,
) -> (Lines, Vec<Step<'h, 'a>>) {
    let columns = columns(parts, style);
    let line = |cells: &[&str]| table::line(cells, &columns.widths);
    let rows = columns.lines.iter().map(|cells| {
        let cells: Vec<&str> = cells.iter().map(String::as_str).collect();
        (line(&cells), String::new())
    });
    let tags: HashMap<&RecordId, &Vec<String>> = parts
        .iter()
        .flat_map(|part| part.rows)
        .map(|row| (&row.record.id, &row.tags))
        .collect();
    let more = |step: &Step| {
        if step.gap.is_some() {
            return String::new();
        }
        let entry = step.entry();
        // The row is that of the first record of the change.
        let first = &step.history.entries[step.index];
        let tags = tags[&first.record.id].join("\n");
        let who = who(&entry.record.actor);
        format!("{tags}\n{}\n{who}", entry.session.host)
    };
    // A change can have a line for what happened before it.
    let id = |step: &Step| format!("{} {}", step.entry().record.id, step.gap.is_some());
    let lines = Lines {
        head: line(&columns.heads),
        rows: rows.collect(),
        more: columns.steps.iter().map(more).collect(),
        ids: columns.steps.iter().map(id).collect(),
    };
    (lines, columns.steps)
}

/// What `trops log -i` shows for a line: the command with the difference of
/// this file only, or what happened outside trops.
pub fn details(
    logs: &[Log],
    step: &Step,
    dir: &TropsDir,
    style: &show::Style,
) -> Result<String, ShowError> {
    let entry = step.entry();
    let Some(gap) = step.gap else {
        // The line of the command can be lost.
        let row = view::find(logs, entry.shown_id());
        let row = row.or_else(|| view::find(logs, &entry.record.id));
        let row = row.ok_or_else(|| ShowError::NotFound(entry.record.id.clone()))?;
        return show::record_of_file(logs, &row, &entry.record.id, dir, style);
    };

    let when = |entry: &Entry| {
        let time = style.time(entry.record.time);
        format!("{time} ({})", entry.shown_id())
    };
    let last = step.index.checked_sub(1);
    let last = last.map(|index| when(&step.history.entries[index]));
    let version = |state: Option<&FileState>| match state {
        None => "no file".to_owned(),
        Some(FileState { blob: None, .. }) => "without content".to_owned(),
        state => step.history.version(state),
    };
    let (versions, more) = match gap {
        Gap::First(state) | Gap::Content(state) => (version(Some(state)), String::new()),
        Gap::Outside { from, to } => (
            format!("{} -> {}", version(from), version(to)),
            metadata(from, to),
        ),
    };
    let mut text = String::new();
    for (name, value) in [
        ("File", Some(entry.file.path.clone())),
        ("What", Some(gap.what().to_owned())),
        ("After", last),
        ("Before", Some(when(entry))),
        ("Version", Some(versions)),
        ("Also", (!more.is_empty()).then_some(more)),
    ] {
        if let Some(value) = value {
            text += &format!("{:<11}{}\n", format!("{name}:"), clean(&value));
        }
    }
    let note = match gap {
        Gap::First(_) => "trops knows no earlier version to compare this one with.",
        Gap::Content(_) => {
            "The content was not recorded before, so nobody can tell whether it changed in between."
        }
        Gap::Outside { from, to } => {
            let repo = &Repo::new(dir.repo());
            let diff = Diffs { repo, style }.between(from, to)?;
            if !diff.is_empty() {
                return Ok(format!("{text}\n{diff}"));
            }
            let has_content = |state: Option<&FileState>| state.is_none_or(|s| s.blob.is_some());
            match has_content(from) && has_content(to) {
                true => "The content is the same.",
                false => {
                    "The content of one of these versions was not recorded, so the difference is not known."
                }
            }
        }
    };
    Ok(format!("{text}\n{note}\n"))
}

/// Such as `modified, 0644 -> 0600`.
fn change(file: &FileChange) -> String {
    let mut text = file.what();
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
    use crate::record::HowFound;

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

    /// The same log, but from another user or workspace, and at another time.
    fn by(user: &str, workspace: &str, minute: usize, log: Log) -> Log {
        let mut log = log;
        log.session.user = user.to_owned();
        log.session.workspace = (!workspace.is_empty()).then(|| workspace.to_owned());
        for record in &mut log.records {
            record.time = format!("2026-12-24T10:{minute:02}:00Z").parse().unwrap();
        }
        log
    }

    /// The versions, those of gaps in brackets, and who made each change.
    fn shown(logs: &[Log]) -> String {
        let root: Root =
            serde_json::from_str(r#"{"host":"host1","user":"user1","workspace":null}"#).unwrap();
        let history = History::with_others(logs, &root, Path::new("/f"));
        let blob = |state: Option<&FileState>| match state {
            None => "none".to_owned(),
            Some(state) => state.blob.clone().unwrap_or("?".to_owned()),
        };
        let mut parts = Vec::new();
        for entry in &history.entries {
            match entry.gap {
                Some(Gap::First(state) | Gap::Content(state)) => {
                    parts.push(format!("({})", blob(Some(state))));
                }
                Some(Gap::Outside { to, .. }) => parts.push(format!("({})", blob(to))),
                None => {}
            }
            let after = blob(entry.file.after.as_ref());
            parts.push(format!("{after}:{}", entry.session.user));
        }
        parts.join(" ")
    }

    #[test]
    fn changes_of_others_take_the_place_of_a_gap() {
        let own = |minute, log| by("user1", "", minute, log);
        let root = |minute, log| by("root", "root", minute, log);
        let first = || own(1, log("aaaa", &[("1", "2")]));
        let last = || own(9, log("bbbb", &[("4", "5")]));

        // Nothing is known about the other one.
        assert_eq!(shown(&[first(), last()]), "(1) 2:user1 (4) 5:user1");
        // One change, two in a row, and two from different ones.
        let fits = [
            vec![root(5, log("cccc", &[("2", "4")]))],
            vec![root(5, log("cccc", &[("2", "3"), ("3", "4")]))],
            vec![
                by("user1", "lab", 6, log("cccc", &[("3", "4")])),
                root(5, log("dddd", &[("2", "3")])),
            ],
        ];
        let expected = [
            "(1) 2:user1 4:root 5:user1",
            "(1) 2:user1 3:root 4:root 5:user1",
            "(1) 2:user1 3:root 4:user1 5:user1",
        ];
        for (others, expected) in fits.into_iter().zip(expected) {
            let logs: Vec<Log> = [last(), first()].into_iter().chain(others).collect();
            assert_eq!(shown(&logs), expected);
        }
        // All of a way that goes back and forth.
        let round = root(5, log("cccc", &[("2", "4"), ("4", "2"), ("2", "4")]));
        assert_eq!(
            shown(&[first(), last(), round]),
            "(1) 2:user1 4:root 2:root 4:root 5:user1"
        );
    }

    #[test]
    fn changes_of_others_that_do_not_fit_are_left_out() {
        let first = || by("user1", "", 1, log("aaaa", &[("1", "2")]));
        let last = || by("user1", "", 9, log("bbbb", &[("4", "5")]));
        let gap = "(1) 2:user1 (4) 5:user1";
        for (minute, changes) in [
            // Another start, another end, and a step that is missing.
            (5, vec![("7", "4")]),
            (5, vec![("2", "7")]),
            (5, vec![("2", "3"), ("7", "4")]),
            // Too early.
            (0, vec![("2", "4")]),
        ] {
            let other = by("root", "root", minute, log("cccc", &changes));
            assert_eq!(shown(&[first(), last(), other]), gap, "{changes:?}");
        }
        let mut other = by("root", "", 5, log("cccc", &[("2", "4")]));
        other.session.host = "host2".to_owned();
        assert_eq!(shown(&[first(), last(), other]), gap);
        // It only recorded the file.
        let mut other = by("root", "root", 5, log("cccc", &[("", "4")]));
        let Details::File(file) = &mut other.records[1].details else {
            panic!();
        };
        file.change = Change::Added;
        let deleted = by("user1", "", 2, log("dddd", &[("2", "")]));
        assert_eq!(
            shown(&[first(), deleted, last(), other]),
            "(1) 2:user1 none:user1 (4) 5:user1"
        );
    }

    #[test]
    fn changes_of_others_before_and_after() {
        let own = by("user1", "", 5, log("aaaa", &[("3", "4")]));
        let before = by(
            "root",
            "root",
            1,
            log("bbbb", &[("8", "9"), ("1", "2"), ("2", "3")]),
        );
        let after = by("root", "root", 7, log("cccc", &[("4", "5"), ("8", "9")]));
        let logs = [own, before, after];
        assert_eq!(shown(&logs), "(1) 2:root 3:root 4:user1 5:root");
        // What is recorded next starts from the own version.
        let root: Root =
            serde_json::from_str(r#"{"host":"host1","user":"user1","workspace":null}"#).unwrap();
        assert_eq!(
            last_of_each(&logs, &root)["/f"]
                .record
                .id
                .session
                .to_string(),
            "aaaa"
        );
        assert_eq!(History::new(&logs, &root, Path::new("/f")).entries.len(), 1);

        // Without content, one end is not enough. This one has the same owner
        // and mode, but it can be another file.
        let without = |minute, user: &str, mut log: Log| {
            for record in &mut log.records {
                if let Details::File(file) = &mut record.details {
                    for state in [&mut file.before, &mut file.after] {
                        state.as_mut().unwrap().blob = None;
                    }
                }
            }
            by(user, user, minute, log)
        };
        let mut own = without(5, "user1", log("aaaa", &[("1", "2")]));
        own.session.workspace = None;
        let other = without(7, "root", log("bbbb", &[("1", "2")]));
        assert_eq!(shown(&[own, other]), "(?) ?:user1");

        // Only others know the file.
        assert_eq!(
            shown(&[by("root", "root", 1, log("bbbb", &[("1", "2")]))]),
            ""
        );
    }

    /// Records of commands that ran at the same time. Each one is such as
    /// `aaaa 10..20 1>2`, with seconds, and with `names` if the line named the
    /// file, or `at 15` if it repeats what someone else recorded then. `user2` is
    /// someone else on the same host.
    fn at_once(changes: &[&str]) -> Vec<Log> {
        let mut logs: Vec<Log> = Vec::new();
        for change in changes {
            let words: Vec<&str> = change.split(' ').collect();
            let (start, end) = words[1].split_once("..").unwrap();
            let (start, end): (u32, u32) = (start.parse().unwrap(), end.parse().unwrap());
            let at = words.iter().position(|word| *word == "at");
            let at = at.map_or(end, |place| words[place + 1].parse().unwrap());
            let (from, to) = words[2].split_once('>').unwrap();
            let mut one = log(words[0], &[(from, to)]);
            if words.contains(&"user2") {
                one.session.user = "user2".to_owned();
            }
            let time = |second: u32| format!("2026-12-24T10:00:{second:02}Z").parse().unwrap();
            let mut file = one.records.pop().unwrap();
            let mut command = file.clone();
            command.time = time(end);
            command.details = Details::Command(Command {
                cwd: "/".to_owned(),
                command: format!("make {}", words[0]),
                exit: 0,
                ms: Some(u64::from(end - start) * 1000),
            });
            file.time = time(at);
            file.id.number = 3;
            if let Details::File(file) = &mut file.details {
                file.of = Some(command.id.clone());
                file.found = (!words.contains(&"names")).then_some(HowFound::During);
            }
            one.records.extend([command, file]);
            logs.push(one);
        }
        logs
    }

    /// Each change with the sessions that recorded it, and what is missing.
    fn history(logs: &[Log]) -> Vec<String> {
        let root: Root =
            serde_json::from_str(r#"{"host":"host1","user":"user1","workspace":null}"#).unwrap();
        let history = History::with_others(logs, &root, Path::new("/f"));
        let blob = |state: &Option<FileState>| state.as_ref().unwrap().blob.clone().unwrap();
        let entries = history.entries.iter().map(|entry| {
            let sessions: Vec<String> = entry
                .records()
                .map(|record| record.id.session.to_string())
                .collect();
            let gap = match entry.gap {
                None | Some(Gap::First(_)) => "",
                Some(_) => " after a gap",
            };
            let (before, after) = (blob(&entry.file.before), blob(&entry.file.after));
            format!("{before}>{after} {}{gap}", sessions.join("+"))
        });
        entries.collect()
    }

    #[test]
    fn commands_at_the_same_time_share_a_change() {
        for (changes, expected) in [
            // The names of the sessions do not matter.
            (
                &["aaaa 1..10 1>2", "bbbb 1..20 1>2 at 10"][..],
                &["1>2 aaaa+bbbb"][..],
            ),
            (
                &["bbbb 1..10 1>2", "aaaa 1..20 1>2 at 10"],
                &["1>2 bbbb+aaaa"],
            ),
            (
                &[
                    "bbbb 1..10 1>2",
                    "aaaa 1..20 1>2 at 10",
                    "cccc 2..30 1>2 at 10",
                    "dddd 40..50 2>3",
                ],
                &["1>2 bbbb+aaaa+cccc", "2>3 dddd"],
            ),
            // The second one started after a part of the change.
            (
                &["aaaa 1..10 1>3", "bbbb 5..20 2>3 at 10"],
                &["1>3 aaaa+bbbb"],
            ),
            // One that names the file is recorded when it ends.
            (
                &["aaaa 1..10 1>2", "bbbb 1..20 1>2 names"],
                &["1>2 bbbb+aaaa"],
            ),
            (
                &["aaaa 1..10 1>2", "bbbb 1..20 1>3 names"],
                &["1>2 aaaa", "1>3 bbbb"],
            ),
            // These ran one after the other, and someone changed it back.
            (
                &["aaaa 1..10 1>2", "bbbb 15..20 1>2"],
                &["1>2 aaaa", "1>2 bbbb after a gap"],
            ),
            (
                &["aaaa 1..10 1>2 names", "bbbb 1..20 1>2 names"],
                &["1>2 aaaa", "1>2 bbbb after a gap"],
            ),
            // Another user has records of their own.
            (
                &["aaaa 1..10 1>2", "bbbb 1..20 1>2 user2", "cccc 30..40 2>3"],
                &["1>2 aaaa+bbbb", "2>3 cccc"],
            ),
            (&["aaaa 1..10 1>2", "bbbb 30..40 1>2 user2"], &["1>2 aaaa"]),
            (
                &[
                    "aaaa 1..10 1>2",
                    "bbbb 11..13 2>3 user2",
                    "cccc 11..14 2>3 at 13 user2",
                    "dddd 20..30 3>4",
                ],
                &["1>2 aaaa", "2>3 bbbb+cccc", "3>4 dddd"],
            ),
        ] {
            assert_eq!(history(&at_once(changes)), expected, "{changes:?}");
        }
    }
}
