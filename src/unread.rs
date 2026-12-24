//! Remembers what a session has read, for `trops log --unread`.
//!
//! A time would not be enough: work from another host can arrive late, with an
//! older time, and earlier work can get its tag later.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::config::TropsDir;
use crate::history::Log;
use crate::record::{Details, SessionId, Target};
use crate::view::Row;

#[derive(Debug, thiserror::Error)]
pub enum UnreadError {
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("cannot understand {}: {source}", path.display())]
    Broken {
        path: PathBuf,
        source: serde_json::Error,
    },
}

/// What one session has read, for each tag.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct State(BTreeMap<String, Position>);

#[derive(Debug, Default, Serialize, Deserialize)]
struct Position {
    /// The last number that was read in each log. A log that is not listed has
    /// nothing that was read.
    read: BTreeMap<String, u64>,
    /// What was left out of a list that was cut short.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    rest: BTreeSet<String>,
}

impl State {
    pub fn load(dir: &TropsDir, session: &SessionId) -> Result<Self, UnreadError> {
        let path = file(dir, session);
        match fs::read(&path) {
            Ok(json) => {
                serde_json::from_slice(&json).map_err(|source| UnreadError::Broken { path, source })
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(source) => Err(UnreadError::Io { path, source }),
        }
    }

    pub fn save(&self, dir: &TropsDir, session: &SessionId) -> Result<(), UnreadError> {
        let path = file(dir, session);
        let json = serde_json::to_vec(self).expect("all keys are texts");
        // Two commands of an AI can run at the same time.
        let new = path.with_extension(format!("{}.new", std::process::id()));
        fs::create_dir_all(dir.read_state())
            .and_then(|()| fs::write(&new, json))
            .and_then(|()| fs::rename(&new, &path))
            .map_err(|source| UnreadError::Io { path, source })
    }

    /// Keeps the rows that have one of the tags and were not read yet, at most
    /// `limit` of them, and counts them as read. Returns how many are left for
    /// the next time.
    ///
    /// `rows` are all rows of `logs`, the oldest one first. The oldest ones are
    /// returned first too, so that nothing in between is missed.
    pub fn read(
        &mut self,
        logs: &[Log],
        rows: &mut Vec<Row>,
        tags: &[String],
        limit: Option<usize>,
    ) -> usize {
        let mut unread_for = vec![HashSet::new(); tags.len()];
        for (tag, unread) in tags.iter().zip(&mut unread_for) {
            let position = self.0.entry(tag.clone()).or_default();
            let had_tag = position.tagged(logs, tag);
            for row in rows.iter().filter(|row| row.tags.contains(tag)) {
                let id = &row.record.id;
                // Output can be added to a command that was read before.
                let files = row.files.iter().map(|(record, _)| record);
                let outputs = row.outputs.iter().map(|(record, _)| record);
                let last = files.chain(outputs).map(|record| record.id.number).max();
                let was_there = last.unwrap_or(0).max(id.number) <= position.last(&id.session);
                let had_tag = row.record.tags.contains(tag)
                    || had_tag.contains(&Target::Record(id.clone()))
                    || had_tag.contains(&Target::Session(id.session.clone()));
                if !(was_there && had_tag) || position.rest.contains(&id.to_string()) {
                    unread.insert(id.clone());
                }
            }
        }

        rows.retain(|row| unread_for.iter().any(|ids| ids.contains(&row.record.id)));
        let shown = limit.unwrap_or(rows.len()).min(rows.len());
        let left = rows.split_off(shown);
        for (tag, unread) in tags.iter().zip(&unread_for) {
            let position = self.0.entry(tag.clone()).or_default();
            position.move_to_end(logs, tag);
            let rest = left.iter().map(|row| &row.record.id);
            let rest = rest.filter(|id| unread.contains(id));
            position.rest = rest.map(ToString::to_string).collect();
        }
        left.len()
    }
}

impl Position {
    fn last(&self, session: &SessionId) -> u64 {
        self.read.get(&session.to_string()).copied().unwrap_or(0)
    }

    /// What had been given this tag afterwards at the time of the last read.
    fn tagged(&self, logs: &[Log], tag: &String) -> HashSet<Target> {
        let records = logs.iter().flat_map(|log| &log.records);
        records
            .filter(|record| record.id.number <= self.last(&record.id.session))
            .filter_map(|record| match &record.details {
                Details::Tag(added) if added.add.contains(tag) => Some(added.of.clone()),
                _ => None,
            })
            .collect()
    }

    /// Lists only the logs that have to do with the tag. In the others, all is
    /// new when they get it.
    fn move_to_end(&mut self, logs: &[Log], tag: &String) {
        let mut sessions = HashSet::new();
        for record in logs.iter().flat_map(|log| &log.records) {
            if record.tags.contains(tag) {
                sessions.insert(&record.id.session);
            }
            if let Details::Tag(added) = &record.details
                && added.add.contains(tag)
            {
                sessions.insert(&record.id.session);
                sessions.insert(match &added.of {
                    Target::Session(session) => session,
                    Target::Record(id) => &id.session,
                });
            }
        }
        for log in logs {
            let session = &log.records[0].id.session;
            let last = log.records.iter().map(|record| record.id.number).max();
            if sessions.contains(session) {
                self.read.insert(session.to_string(), last.unwrap_or(0));
            }
        }
    }
}

fn file(dir: &TropsDir, session: &SessionId) -> PathBuf {
    dir.read_state().join(format!("{session}.json"))
}
