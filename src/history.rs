//! Reads what was recorded earlier.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::Path;

use jiff::Timestamp;

use crate::config::TropsDir;
use crate::git::Repo;
use crate::record::{Actor, Details, FileChange, Record, Session, SessionId};
use crate::root::Root;
use crate::session_log::{self, LogError, UnreadableLine};
use crate::versions::History;

/// The log of one session.
#[derive(Debug)]
pub struct Log {
    pub session: Session,
    pub records: Vec<Record>,
    pub unreadable: Vec<UnreadableLine>,
    /// Received from another host.
    pub is_from_elsewhere: bool,
}

impl Log {
    pub fn id(&self) -> &SessionId {
        &self.records[0].id.session
    }

    /// Nothing if the first record does not describe a session.
    pub fn new(records: Vec<Record>, unreadable: Vec<UnreadableLine>) -> Option<Self> {
        let Details::Session(session) = &records.first()?.details else {
            return None;
        };
        Some(Self {
            session: session.clone(),
            records,
            unreadable,
            is_from_elsewhere: false,
        })
    }
}

/// The logs of this host and those that were received from others, in no
/// special order.
pub fn logs(dir: &TropsDir) -> Result<Vec<Log>, LogError> {
    let mut logs = logs_of_this_host(dir)?;
    let repo = Repo::new(dir.repo());
    if !repo.is_shared() {
        return Ok(logs);
    }
    // The repository also has copies of the own ones, which can be older.
    let known: HashSet<String> = logs
        .iter()
        .map(|log| log.records[0].id.session.to_string())
        .collect();
    for (_, text) in repo.logs(&known)? {
        let contents = session_log::parse(&text);
        logs.extend(
            Log::new(contents.records, contents.unreadable).map(|log| Log {
                is_from_elsewhere: true,
                ..log
            }),
        );
    }
    Ok(logs)
}

/// A file without a session record at its start is not a log.
pub fn logs_of_this_host(dir: &TropsDir) -> Result<Vec<Log>, LogError> {
    let live = dir.live();
    let io = |source| LogError::Io {
        path: live.clone(),
        source,
    };
    let entries = match fs::read_dir(&live) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries.map_err(io)?,
    };
    let mut logs = Vec::new();
    for entry in entries {
        let path = entry.map_err(io)?.path();
        if path
            .extension()
            .is_none_or(|extension| extension != "jsonl")
        {
            continue;
        }
        let contents = session_log::read(&path)?;
        logs.extend(Log::new(contents.records, contents.unreadable));
    }
    Ok(logs)
}

/// The session that started last on this host. Those of people come first, because an AI tool
/// starts a session of its own every time.
pub fn newest(logs: &[Log]) -> Option<SessionId> {
    let here = logs.iter().filter(|log| !log.is_from_elsewhere);
    let started = here.map(|log| &log.records[0]);
    let last = started.max_by_key(|record| (record.actor == Actor::Human, record.time))?;
    Some(last.id.session.clone())
}

/// The newest record of a file.
#[derive(Debug, Clone)]
pub struct Last {
    pub time: Timestamp,
    pub file: FileChange,
}

/// When and how this root last recorded a file. Nothing if it never did.
pub fn last(dir: &TropsDir, root: &Root, path: &Path) -> Result<Option<Last>, LogError> {
    let logs = logs_of_this_host(dir)?;
    let last = History::new(&logs, root, path).entries.pop();
    Ok(last.map(|entry| Last {
        time: entry.record.time,
        file: entry.file.clone(),
    }))
}
