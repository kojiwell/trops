//! Reads what was recorded earlier.

use std::fs;
use std::io;
use std::path::Path;

use jiff::Timestamp;

use crate::config::TropsDir;
use crate::record::{Actor, Details, FileChange, Record, Session, SessionId};
use crate::root::Root;
use crate::session_log::{self, LogError, UnreadableLine};

/// The log of one session.
#[derive(Debug)]
pub struct Log {
    pub session: Session,
    pub records: Vec<Record>,
    pub unreadable: Vec<UnreadableLine>,
}

impl Log {
    /// Nothing if the first record does not describe a session.
    pub fn new(records: Vec<Record>, unreadable: Vec<UnreadableLine>) -> Option<Self> {
        let Details::Session(session) = &records.first()?.details else {
            return None;
        };
        Some(Self {
            session: session.clone(),
            records,
            unreadable,
        })
    }
}

/// All logs on this host, in no special order. A file without a session record
/// at its start is not a log.
pub fn logs(dir: &TropsDir) -> Result<Vec<Log>, LogError> {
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

/// The session that started last. Those of people come first, because an AI tool
/// starts a session of its own every time.
pub fn newest(logs: &[Log]) -> Option<SessionId> {
    let started = logs.iter().map(|log| &log.records[0]);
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
    let path = path.to_string_lossy();
    let logs = logs(dir)?;
    let last = logs
        .iter()
        .filter(|log| {
            log.session.workspace.as_deref() == root.workspace.as_ref().map(AsRef::as_ref)
                && log.session.host == root.host.as_ref()
                && log.session.user == root.user
        })
        .flat_map(|log| &log.records)
        .filter_map(|record| match &record.details {
            Details::File(file) if file.path == path => Some((record, file)),
            _ => None,
        })
        .max_by_key(|(record, _)| (record.time, record.id.number));
    Ok(last.map(|(record, file)| Last {
        time: record.time,
        file: file.clone(),
    }))
}
