//! What others recorded about a file while a command ran.
//!
//! If two commands that have nothing to do with each other run at the same time,
//! nobody can tell which of them made a change. The one that ends first has
//! recorded it, and the other one then repeats that record, with the same time
//! and the same versions. So the history can show one change with both commands.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};

use crate::config::TropsDir;
use crate::files::Stat;
use crate::history::Log;
use crate::record::{
    Actor, Change, Details, FileChange, FileState, HowFound, RecordId, SessionId, Skipped,
};
use crate::root::Root;
use crate::session;
use crate::session_log;
use crate::versions;

/// Nothing stands for no file.
pub(super) type State = Option<FileState>;

/// A change that was recorded since the command started. Several commands can
/// have recorded it.
#[derive(Debug)]
struct Step {
    time: Timestamp,
    before: State,
    after: State,
    skipped: Option<Skipped>,
    /// When the command of this record started, if it is known.
    started: Option<Timestamp>,
    /// It does not belong to the command that has ended now.
    is_left_out: bool,
}

/// A part of what happened to the file while the command ran.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Piece {
    pub time: Timestamp,
    pub before: State,
    pub after: State,
    pub skipped: Option<Skipped>,
}

impl Piece {
    pub fn into_change(self, command: &RecordId, path: &str) -> FileChange {
        FileChange {
            of: Some(command.clone()),
            found: Some(HowFound::During),
            cwd: None,
            path: path.to_owned(),
            change: match (&self.before, &self.after) {
                (None, _) => Change::Created,
                (_, None) => Change::Deleted,
                _ => Change::Modified,
            },
            skipped: self.skipped,
            before: self.before,
            after: self.after,
        }
    }
}

/// The records of this root since a command started.
pub(super) struct Meanwhile<'a> {
    dir: &'a TropsDir,
    noted: Timestamp,
    steps: HashMap<String, Vec<Step>>,
}

impl<'a> Meanwhile<'a> {
    /// `noted` is when trops looked at the files before the command.
    pub fn read(
        dir: &'a TropsDir,
        root: &Root,
        command: &'a RecordId,
        noted: Duration,
        paths: &HashSet<&str>,
    ) -> io::Result<Self> {
        let noted = SignedDuration::try_from(noted).map_err(io::Error::other)?;
        // The records have whole milliseconds.
        let noted = SignedDuration::from_millis(noted.as_millis() as i64);
        let noted = Timestamp::from_duration(noted).map_err(io::Error::other)?;
        let logs = logs_since(dir, root, noted)?;
        let mut relatives = Relatives::new(dir, &command.session, noted);
        // A command can wait before it starts, such as for a permission.
        let commands = logs.iter().flat_map(|log| &log.records);
        let commands: HashMap<&RecordId, Option<Timestamp>> = commands
            .filter_map(|record| match &record.details {
                Details::Command(command) => {
                    Some((&record.id, versions::start_of(command, record.time)))
                }
                _ => None,
            })
            .collect();
        let started = commands.get(command).copied().flatten();
        let started = started.and_then(|started| started.checked_sub(versions::INEXACT).ok());
        let started = started.map_or(noted, |started| started.max(noted));

        let mut found = Vec::new();
        for log in &logs {
            for record in log.records.iter().filter(|record| record.time >= noted) {
                let Details::File(file) = &record.details else {
                    continue;
                };
                if paths.contains(file.path.as_str()) && file.of.as_ref() != Some(command) {
                    found.push((record, file));
                }
            }
        }
        found.sort_by_key(|(record, _)| {
            let id = &record.id;
            (record.time, id.session.to_string(), id.number)
        });
        let mut steps: HashMap<String, Vec<Step>> = HashMap::new();
        for (record, file) in found {
            let of = file.of.as_ref().and_then(|of| commands.get(of).copied());
            let step = Step {
                time: record.time,
                before: file.before.clone(),
                after: file.after.clone(),
                skipped: file.skipped.clone(),
                // An edit takes no time.
                started: if file.of.is_some() {
                    of.flatten()
                } else {
                    Some(record.time)
                },
                is_left_out: file.found.is_none()
                    || record.time < started
                    || relatives.contains(&record.id.session),
            };
            let steps = steps.entry(file.path.clone()).or_default();
            match steps.last_mut().filter(|last| last.is_same(&step)) {
                // What one of them leaves out is left out.
                Some(last) => last.is_left_out |= step.is_left_out,
                None => steps.push(step),
            }
        }
        Ok(Self { dir, noted, steps })
    }

    /// Whether anyone else has recorded a change of this file.
    pub fn knows(&self, path: &str) -> bool {
        self.steps.contains_key(path)
    }

    /// The parts that belong to the command too, apart from what nobody has
    /// recorded yet. `seen` is what the file was before the command, if it was
    /// different from its newest record at that time.
    pub fn pieces(&self, path: &str, newest: &RecordId, seen: Option<State>) -> Vec<Piece> {
        let Some(steps) = self.steps.get(path) else {
            return Vec::new();
        };
        let recorded = state_of(self.dir, newest, path);
        let (start, skip) = match seen {
            Some(seen) => {
                let is_first = steps[0].before == seen;
                let same = steps.iter().position(|step| step.after == seen);
                // It was changed before the command, and recorded afterwards.
                let skip = same.filter(|_| !is_first).map_or(0, |place| place + 1);
                (seen, skip)
            }
            None => {
                let start = recorded.clone();
                (start.unwrap_or_else(|| steps[0].before.clone()), 0)
            }
        };
        pieces(start, recorded, &steps[skip..], self.noted)
    }
}

/// Goes through the steps, from what the file was when the command started.
/// `recorded` is its newest record at that time.
fn pieces(mut now: State, recorded: Option<State>, steps: &[Step], noted: Timestamp) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let mut known = HashSet::from([now.clone()]);
    known.extend(recorded);
    for step in steps {
        let mut add = |time, before: &State, after: &State| {
            pieces.push(Piece {
                time,
                before: before.clone(),
                after: after.clone(),
                skipped: step.skipped.clone(),
            });
        };
        // Otherwise the other command started earlier, and what it saw then is
        // no news.
        let is_later = step.started.is_some_and(|started| started >= noted);
        if step.before != now && !known.contains(&step.before) && is_later {
            // Nobody has recorded this. It comes before the record of the step.
            let time = step.time - SignedDuration::from_millis(1);
            add(time, &now, &step.before);
            now.clone_from(&step.before);
        }
        if !step.is_left_out {
            if now == step.before {
                add(step.time, &step.before, &step.after);
            } else if now != step.after {
                add(step.time, &now, &step.after);
            }
        }
        now.clone_from(&step.after);
        known.extend([step.before.clone(), step.after.clone()]);
    }
    pieces
}

impl Step {
    /// Whether this is one more record of the same change.
    fn is_same(&self, next: &Self) -> bool {
        self.after == next.after && (self.before == next.before || self.time == next.time)
    }
}

/// The own logs that someone has written to since then.
fn logs_since(dir: &TropsDir, root: &Root, since: Timestamp) -> io::Result<Vec<Log>> {
    // Some disks only know the time in whole seconds.
    let since = since.as_second() - 2;
    let mut logs = Vec::new();
    for entry in fs::read_dir(dir.live())?.flatten() {
        let path = entry.path();
        let is_log = path.extension().is_some_and(|end| end == "jsonl");
        if !is_log || Stat::of(&path).is_none_or(|stat| stat.modified.0 < since) {
            continue;
        }
        let contents = session_log::read(&path).map_err(io::Error::other)?;
        let log = Log::new(contents.records, contents.unreadable);
        logs.extend(log.filter(|log| versions::is_of(log, root)));
    }
    Ok(logs)
}

/// What the file was after this record.
fn state_of(dir: &TropsDir, id: &RecordId, path: &str) -> Option<State> {
    let log = session_log::read(&dir.live_log(&id.session)).ok()?;
    let record = log.records.into_iter().find(|record| record.id == *id)?;
    match record.details {
        Details::File(file) if file.path == path => Some(file.after),
        _ => None,
    }
}

/// Sessions that were started from a command. What they have recorded is theirs,
/// and not once more that of the command.
struct Relatives<'a> {
    dir: &'a TropsDir,
    session: &'a SessionId,
    /// When the command started.
    since: Timestamp,
    known: HashMap<SessionId, bool>,
}

impl<'a> Relatives<'a> {
    fn new(dir: &'a TropsDir, session: &'a SessionId, since: Timestamp) -> Self {
        // A shell runs one command after another, so what was recorded in the
        // meantime ran inside of this one. An AI can run several at once.
        let actor = session::actor(dir, session);
        let is_inside = actor.is_ok_and(|actor| actor == Actor::Human);
        Self {
            dir,
            session,
            since,
            known: HashMap::from([(session.clone(), is_inside)]),
        }
    }

    fn contains(&mut self, other: &SessionId) -> bool {
        if let Some(known) = self.known.get(other) {
            return *known;
        }
        let mut seen = HashSet::new();
        let mut open = vec![other.clone()];
        let mut is_found = false;
        while let Some(id) = open.pop() {
            if id == *self.session {
                is_found = true;
                break;
            }
            if seen.insert(id.clone()) {
                open.extend(self.origins(&id));
            }
        }
        self.known.insert(other.clone(), is_found);
        is_found
    }

    /// The sessions that this one was started from.
    fn origins(&self, id: &SessionId) -> Vec<SessionId> {
        let Ok((first, session)) = session_log::first(&self.dir.live_log(id)) else {
            return Vec::new();
        };
        // An AI can go on with an earlier session. A shell that is older than the
        // command was started from another one.
        if first.actor == Actor::Human && first.time < self.since {
            return Vec::new();
        }
        let mut origins = session::started_from(self.dir, id);
        origins.extend(session.parent);
        origins
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn time(ms: i64) -> Timestamp {
        Timestamp::from_millisecond(1_800_000_000_000 + ms).unwrap()
    }

    fn state(name: &str) -> State {
        (name != "-").then(|| FileState {
            blob: Some(name.to_owned()),
            owner: "user1".to_owned(),
            group: "user1".to_owned(),
            mode: "0644".to_owned(),
        })
    }

    /// Each step is such as `10 1>2 from 5`. One with `no` is left out.
    fn check(start: &str, steps: &[&str], expected: &[&str]) {
        // `2(1)` is 2, while 1 was recorded.
        let (start, recorded) = match start.split_once('(') {
            Some((start, recorded)) => (start, Some(state(recorded.trim_end_matches(')')))),
            None => (start, None),
        };
        let steps = steps.iter().map(|step| {
            let words: Vec<&str> = step.split(' ').collect();
            let (before, after) = words[1].split_once('>').unwrap();
            let started = words.iter().position(|word| *word == "from");
            Step {
                time: time(words[0].parse().unwrap()),
                before: state(before),
                after: state(after),
                skipped: None,
                started: started.map(|place| time(words[place + 1].parse().unwrap())),
                is_left_out: words.contains(&"no"),
            }
        });
        let steps: Vec<Step> = steps.collect();
        let name = |state: &State| {
            let blob = state.as_ref().and_then(|state| state.blob.clone());
            blob.unwrap_or_else(|| "-".to_owned())
        };
        let found: Vec<String> = pieces(state(start), recorded, &steps, time(0))
            .iter()
            .map(|piece| {
                let ms = piece.time.as_millisecond() - time(0).as_millisecond();
                format!("{ms} {}>{}", name(&piece.before), name(&piece.after))
            })
            .collect();
        assert_eq!(found, expected, "{start} {steps:?}");
    }

    #[test]
    fn the_changes_of_others_are_repeated_exactly() {
        check("1", &["10 1>2", "20 2>-"], &["10 1>2", "20 2>-"]);
        check("1", &["10 1>2", "20 2>3 no"], &["10 1>2"]);
        check("1", &["10 1>2 no", "20 2>3"], &["20 2>3"]);
        // The other one is around it.
        check("1", &["10 1>2", "20 1>3 no from 5"], &["10 1>2"]);
        check("1", &["10 1>2", "20 1>3 from 5"], &["10 1>2", "20 2>3"]);
    }

    #[test]
    fn what_nobody_has_recorded_is_added() {
        check("1", &["10 2>3 from 5"], &["9 1>2", "10 2>3"]);
        check("1", &["10 2>3 no from 5"], &["9 1>2"]);
        check(
            "1",
            &["10 1>2", "20 3>4 from 15"],
            &["10 1>2", "19 2>3", "20 3>4"],
        );
    }

    #[test]
    fn what_was_before_the_command_is_not() {
        // The other command started first, and the file was 2 when this one did.
        check("2", &["10 1>3 from -5"], &["10 2>3"]);
        check("2", &["10 1>3"], &["10 2>3"]);
        check("2", &["10 1>3 no from -5"], &[]);
        // It had looked at the file first, but waited before it ran.
        check("2(1)", &["10 1>3 from 5"], &["10 2>3"]);
    }
}
