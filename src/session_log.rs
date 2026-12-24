//! The log file of one session: one record on each line, lines only added.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::Deserialize;

use crate::git::GitError;
use crate::record::{Actor, Details, FORMAT_VERSION, Record, RecordId, Session, SessionId};

/// How much of the end of a log is read first, to find the last record.
const TAIL: u64 = 8 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum LogError {
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("{}: no record of session {session} found", path.display())]
    NoRecord { path: PathBuf, session: SessionId },
    #[error("{}: the first line does not describe a session", path.display())]
    NoSession { path: PathBuf },
    #[error("a session record can only be the first line of a log")]
    SecondSession,
    #[error("cannot read the records of other hosts: {0}")]
    Shared(#[from] GitError),
    #[error("a record is not valid JSON: {0}")]
    Json(#[from] serde_json::Error),
}

/// What the caller knows about a new record. The log adds the ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub time: Timestamp,
    pub actor: Actor,
    pub tags: Vec<String>,
    pub details: Details,
}

/// Adds records to the log of one session.
///
/// Several processes may do this at the same time.
#[derive(Debug, Clone)]
pub struct SessionLog {
    path: PathBuf,
    session: SessionId,
}

impl SessionLog {
    /// Starts a new log. Fails if the file already exists.
    pub fn create(
        path: impl Into<PathBuf>,
        id: SessionId,
        time: Timestamp,
        actor: Actor,
        tags: Vec<String>,
        session: Session,
    ) -> Result<Self, LogError> {
        let log = Self::open(path, id);
        let entry = Entry {
            time,
            actor,
            tags,
            details: Details::Session(session),
        };
        let line = log.line(1, entry)?;
        OpenOptions::new()
            .append(true)
            .create_new(true)
            // Logs can hold private details of the work.
            .mode(0o600)
            .open(&log.path)
            .and_then(|mut file| {
                file.lock()?;
                file.write_all(&line)
            })
            .map_err(|source| log.io(source))?;
        Ok(log)
    }

    /// Refers to a log that was created earlier.
    pub fn open(path: impl Into<PathBuf>, id: SessionId) -> Self {
        Self {
            path: path.into(),
            session: id,
        }
    }

    /// Adds one record, and returns the ID it was given.
    pub fn append(&self, entry: Entry) -> Result<RecordId, LogError> {
        if matches!(entry.details, Details::Session(_)) {
            return Err(LogError::SecondSession);
        }
        let mut file = OpenOptions::new()
            .read(true)
            .append(true)
            .open(&self.path)
            .map_err(|source| self.io(source))?;
        // Held until the file is closed, so that nobody else can take the
        // same number.
        file.lock().map_err(|source| self.io(source))?;

        let end = self.end_of(&mut file).map_err(|source| self.io(source))?;
        let last = end.last_number.ok_or_else(|| LogError::NoRecord {
            path: self.path.clone(),
            session: self.session.clone(),
        })?;
        let number = last + 1;
        let mut line = self.line(number, entry)?;
        if end.unfinished {
            // Keeps the half-written line apart instead of removing it.
            line.insert(0, b'\n');
        }
        file.write_all(&line).map_err(|source| self.io(source))?;
        Ok(RecordId {
            session: self.session.clone(),
            number,
        })
    }

    fn line(&self, number: u64, entry: Entry) -> Result<Vec<u8>, LogError> {
        let mut line = serde_json::to_vec(&Record {
            version: FORMAT_VERSION,
            id: RecordId {
                session: self.session.clone(),
                number,
            },
            time: entry.time,
            actor: entry.actor,
            tags: entry.tags,
            details: entry.details,
        })?;
        line.push(b'\n');
        Ok(line)
    }

    /// Looks at the end of the file only, because a log can be long and this
    /// runs for every command.
    fn end_of(&self, file: &mut File) -> io::Result<End> {
        /// Reads records of any kind, including ones from a newer version.
        #[derive(Deserialize)]
        struct OnlyId {
            id: RecordId,
        }

        let length = file.metadata()?.len();
        let mut size = TAIL;
        loop {
            let start = length.saturating_sub(size);
            let mut tail = Vec::new();
            file.seek(SeekFrom::Start(start))?;
            file.read_to_end(&mut tail)?;

            // The first piece may be the end of a longer line. Such a piece is
            // not valid JSON, so it is skipped like any other broken line.
            let last_number = tail
                .rsplit(|byte| *byte == b'\n')
                .filter_map(|line| serde_json::from_slice::<OnlyId>(line).ok())
                .find(|line| line.id.session == self.session)
                .map(|line| line.id.number);
            if last_number.is_some() || start == 0 {
                return Ok(End {
                    last_number,
                    unfinished: tail.last().is_some_and(|byte| *byte != b'\n'),
                });
            }
            size *= 4;
        }
    }

    fn io(&self, source: io::Error) -> LogError {
        LogError::Io {
            path: self.path.clone(),
            source,
        }
    }
}

struct End {
    last_number: Option<u64>,
    /// The last line has no line break.
    unfinished: bool,
}

/// The first record of a log, which says who works where.
pub fn first(path: &Path) -> Result<(Record, Session), LogError> {
    let io = |source| LogError::Io {
        path: path.to_owned(),
        source,
    };
    let mut line = Vec::new();
    BufReader::new(File::open(path).map_err(io)?)
        .read_until(b'\n', &mut line)
        .map_err(io)?;
    let record: Record = serde_json::from_slice(&line)?;
    match &record.details {
        Details::Session(session) => {
            let session = session.clone();
            Ok((record, session))
        }
        _ => Err(LogError::NoSession {
            path: path.to_owned(),
        }),
    }
}

/// Everything found in a log file.
#[derive(Debug, Default)]
pub struct Contents {
    pub records: Vec<Record>,
    /// Lines that could not be read, for example after a crash.
    pub unreadable: Vec<UnreadableLine>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct UnreadableLine {
    /// Counted from 1.
    pub line: usize,
    pub reason: String,
}

/// Reads a whole log. A line that cannot be read does not hide the others.
pub fn read(path: &Path) -> Result<Contents, LogError> {
    let bytes = fs::read(path).map_err(|source| LogError::Io {
        path: path.to_owned(),
        source,
    })?;
    Ok(parse(&bytes))
}

pub fn parse(bytes: &[u8]) -> Contents {
    let mut contents = Contents::default();
    for (index, line) in bytes.split(|byte| *byte == b'\n').enumerate() {
        if line.trim_ascii().is_empty() {
            continue;
        }
        match serde_json::from_slice(line) {
            Ok(record) => contents.records.push(record),
            Err(error) => contents.unreadable.push(UnreadableLine {
                line: index + 1,
                reason: error.to_string(),
            }),
        }
    }
    contents
}
