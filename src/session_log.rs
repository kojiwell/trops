//! The log file of one session: one record on each line, lines only added.
//!
//! The only exception is `trops remove`. It overwrites the line of a deleted
//! record with spaces, so everything else stays at its place. Of a request, only
//! the words are overwritten, because the line also marks where it begins.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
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
        self.add(entry, true)
    }

    /// The same for something that happened earlier. It keeps its time, also if
    /// the record before is a little newer.
    pub fn append_earlier(&self, entry: Entry) -> Result<RecordId, LogError> {
        self.add(entry, false)
    }

    fn add(&self, mut entry: Entry, in_order: bool) -> Result<RecordId, LogError> {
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
        // Another process can have taken the time later, but have come first.
        // A larger difference means that the clock was changed.
        if in_order
            && let Some(last) = end.last_time
            && last > entry.time
            && last.duration_since(entry.time) < SignedDuration::from_secs(1)
        {
            entry.time = last;
        }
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
        let length = file.metadata()?.len();
        let mut size = TAIL;
        loop {
            let start = length.saturating_sub(size);
            let mut tail = Vec::new();
            file.seek(SeekFrom::Start(start))?;
            file.read_to_end(&mut tail)?;

            // The first piece may be the end of a longer line. Such a piece is
            // not valid JSON, so it is skipped like any other broken line.
            let mut deleted = 0;
            let mut last_number = None;
            let mut last_time = None;
            for line in tail.rsplit(|byte| *byte == b'\n') {
                if is_deleted(line) {
                    // Its number must not be given to another record.
                    deleted += 1;
                } else if let Ok(found) = serde_json::from_slice::<OnlyId>(line)
                    && found.id.session == self.session
                {
                    last_number = Some(found.id.number + deleted);
                    let time = serde_json::from_slice::<OnlyTime>(line);
                    last_time = time.ok().map(|line| line.time);
                    break;
                }
            }
            if last_number.is_some() || start == 0 {
                return Ok(End {
                    last_number,
                    last_time,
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

/// Reads records of any kind, including ones from a newer version.
#[derive(Deserialize)]
struct OnlyId {
    id: RecordId,
}

#[derive(Deserialize)]
struct OnlyTime {
    time: Timestamp,
}

/// Whether a record was here that is deleted now.
fn is_deleted(line: &[u8]) -> bool {
    !line.is_empty() && line.iter().all(|byte| *byte == b' ')
}

/// The lines of some records of one log: the number of each record, with the
/// place of its line and the length. For the words of a request, it is only the
/// part of the line that has them.
pub type Lines = BTreeMap<u64, (usize, usize)>;

/// Where the lines of these records are.
pub(crate) fn lines_of(text: &[u8], is_wanted: impl Fn(&Record) -> bool) -> Lines {
    let lines = places(text).filter_map(|(start, line)| {
        let record: Record = serde_json::from_slice(line).ok()?;
        is_wanted(&record).then_some((record.id.number, (start, line.len())))
    });
    lines.collect()
}

/// Where the words of a request are. Nothing if they were not kept. Without this
/// part, the line is still a valid one.
pub(crate) fn words_of(text: &[u8], number: u64) -> Option<(usize, usize)> {
    places(text).find_map(|(start, line)| {
        let id = serde_json::from_slice::<OnlyId>(line).ok()?.id;
        let (place, length) = (id.number == number).then(|| words_in(line)).flatten()?;
        Some((start + place, length))
    })
}

/// The field `text` with the comma before it. Inside of a value, the quotes
/// would have a backslash.
fn words_in(line: &[u8]) -> Option<(usize, usize)> {
    const FIELD: &[u8] = b",\"text\":\"";
    let place = line.windows(FIELD.len()).position(|part| part == FIELD)?;
    let mut end = place + FIELD.len();
    while *line.get(end)? != b'"' {
        end += if line[end] == b'\\' { 2 } else { 1 };
    }
    Some((place, end + 1 - place))
}

fn places(text: &[u8]) -> impl Iterator<Item = (usize, &[u8])> {
    let mut start = 0;
    text.split(|byte| *byte == b'\n').map(move |line| {
        let place = start;
        start += line.len() + 1;
        (place, line)
    })
}

/// Whether this record was deleted, so that only spaces are left of its line.
pub(crate) fn is_empty_line(text: &[u8], number: u64) -> bool {
    let index = usize::try_from(number).ok().and_then(|n| n.checked_sub(1));
    let line = index.and_then(|index| text.split(|byte| *byte == b'\n').nth(index));
    line.is_some_and(is_deleted)
}

/// The records in this part of a log, one on each line. Those that were deleted
/// have left an empty one, and the last one can still be written.
pub(crate) fn lines_with_records(text: &[u8]) -> impl Iterator<Item = &[u8]> {
    let lines = text.split_inclusive(|byte| *byte == b'\n');
    lines.filter(|line| line.ends_with(b"\n") && !line.trim_ascii().is_empty())
}

/// The ID of the record on such a line, if it can be read.
pub(crate) fn id_in(line: &[u8]) -> Option<RecordId> {
    serde_json::from_slice::<OnlyId>(line)
        .ok()
        .map(|line| line.id)
}

/// Those of the lines that are still in this text.
fn remaining(text: &[u8], lines: &Lines) -> Vec<(usize, usize)> {
    let known: BTreeMap<usize, usize> = lines.values().copied().collect();
    let found = places(text).filter_map(|(start, line)| {
        if line.is_empty() || is_deleted(line) {
            return None;
        }
        let end = start + line.len();
        let whole = (start, line.len());
        let is_part = |(place, length): (usize, usize)| start < place && place + length < end;
        match serde_json::from_slice::<OnlyId>(line) {
            Ok(about) => match *lines.get(&about.id.number)? {
                part if is_part(part) => {
                    words_in(line).map(|(place, length)| (start + place, length))
                }
                _ => Some(whole),
            },
            // Only half of it was overwritten when the computer stopped.
            Err(_) if known.get(&start) == Some(&line.len()) => Some(whole),
            Err(_) => {
                let (place, length) = known.range(start + 1..end).next()?;
                Some((*place, *length)).filter(|part| is_part(*part))
            }
        }
    });
    found.collect()
}

/// The log without these records. Nothing if it has none of them.
pub(crate) fn without(text: &[u8], lines: &Lines) -> Option<Vec<u8>> {
    let found = remaining(text, lines);
    let mut text = text.to_owned();
    for (start, length) in &found {
        text[*start..start + length].fill(b' ');
    }
    (!found.is_empty()).then_some(text)
}

/// Overwrites these records in a log. The file stays the same one, because
/// other programs may have it open, and it is never shorter in between.
pub(crate) fn delete(path: &Path, lines: &Lines) -> Result<(), LogError> {
    let delete = || {
        let mut file = OpenOptions::new().read(true).write(true).open(path)?;
        file.lock()?;
        let mut text = Vec::new();
        file.read_to_end(&mut text)?;
        for (start, length) in remaining(&text, lines) {
            file.write_all_at(&vec![b' '; length], start as u64)?;
        }
        file.sync_all()
    };
    delete().map_err(|source| LogError::Io {
        path: path.to_owned(),
        source,
    })
}

struct End {
    last_number: Option<u64>,
    last_time: Option<Timestamp>,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::Note;

    fn text(numbers: std::ops::RangeInclusive<u64>) -> String {
        let line = |number| {
            let text = "x".repeat(200);
            format!(
                r#"{{"v":1,"id":"k7m2q9x4-{number}","time":"2026-12-24T01:02:03Z","kind":"note","actor":{{"type":"human"}},"tags":[],"text":"{text}"}}"#
            ) + "\n"
        };
        numbers.map(line).collect()
    }

    fn append(path: &Path) -> u64 {
        append_at(path, "2026-12-24T01:02:03Z")
    }

    fn append_at(path: &Path, time: &str) -> u64 {
        let log = SessionLog::open(path, "k7m2q9x4".parse().unwrap());
        let entry = Entry {
            time: time.parse().unwrap(),
            actor: Actor::Human,
            tags: Vec::new(),
            details: Details::Note(Note { text: "new".into() }),
        };
        log.append(entry).unwrap().number
    }

    #[test]
    fn a_later_number_has_no_earlier_time() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("k7m2q9x4.jsonl");
        let first = text(1..=1);
        for (before, now, expected) in [
            // Two processes at once, and a record of an earlier version.
            ("03.457Z", "03.456Z", "03.457Z"),
            ("04Z", "03.6Z", "04Z"),
            ("03.456Z", "03.456Z", "03.456Z"),
            ("03.456Z", "03.457Z", "03.457Z"),
            // The clock was changed.
            ("05Z", "03.456Z", "03.456Z"),
        ] {
            fs::write(&path, first.replace("03Z", before)).unwrap();
            append_at(&path, &format!("2026-12-24T01:02:{now}"));
            let records = read(&path).unwrap().records;
            let expected: Timestamp = format!("2026-12-24T01:02:{expected}").parse().unwrap();
            assert_eq!(records[1].time, expected, "{before} {now}");
        }
    }

    #[test]
    fn a_deleted_number_is_not_used_again() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("k7m2q9x4.jsonl");
        // Much more than what is read first.
        let before = text(1..=100);
        fs::write(&path, &before).unwrap();
        let lines = lines_of(before.as_bytes(), |record| record.id.number > 3);
        assert_eq!(lines.len(), 97);
        delete(&path, &lines).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().len(), before.len() as u64);
        assert_eq!(read(&path).unwrap().records.len(), 3);
        assert_eq!(append(&path), 101);
        assert_eq!(append(&path), 102);

        // Again, also if the end of a line is missing.
        let mut after = fs::read(&path).unwrap();
        after.extend(b"{\"v\":1,\"id\"");
        fs::write(&path, &after).unwrap();
        delete(&path, &lines).unwrap();
        assert_eq!(fs::read(&path).unwrap(), after);
        assert_eq!(append(&path), 103);
        assert_eq!(read(&path).unwrap().records.len(), 6);
    }

    #[test]
    fn only_the_words_of_a_request_are_deleted() {
        let request = r#"{"v":1,"id":"k7m2q9x4-2","time":"2026-12-24T01:02:03Z","kind":"request","actor":{"type":"human"},"tags":["a,\"text\":\"b"],"text":"one \"two\", \\"}"#;
        assert_eq!(
            serde_json::from_str::<Record>(request).unwrap().details,
            Details::Request(crate::record::Request {
                text: Some(r#"one "two", \"#.into())
            })
        );
        let log = format!("{}{request}\n{}", text(1..=1), text(3..=4)).into_bytes();
        let part = words_of(&log, 2).unwrap();
        let lines = Lines::from([(2, part)]);
        let expected = without(&log, &lines).unwrap();
        assert_eq!(expected.len(), log.len());
        let (before, after) = (parse(&log).records, parse(&expected).records);
        assert_eq!(after.len(), 4);
        for (before, mut after) in before.into_iter().zip(after) {
            if after.id.number == 2 {
                let details = Details::Request(crate::record::Request { text: None });
                assert_eq!(after.details, details);
                after.details = before.details.clone();
            }
            assert_eq!(before, after);
        }
        assert_eq!(without(&expected, &lines), None);
        assert_eq!(words_of(&expected, 2), None);
        // Stopped at any byte.
        for end in part.0..part.0 + part.1 {
            let mut half = log.clone();
            half[part.0..end].fill(b' ');
            assert_eq!(without(&half, &lines).unwrap(), expected, "{end}");
        }
        assert!(!is_empty_line(&expected, 2));
    }

    #[test]
    fn a_half_deleted_line_is_finished() {
        let text = text(1..=5).into_bytes();
        let lines = lines_of(&text, |record| record.id.number == 2);
        let expected = without(&text, &lines).unwrap();
        assert_eq!(without(&expected, &lines), None);
        let (start, length) = lines[&2];
        for end in [1, 20, length - 1] {
            let mut half = text.clone();
            half[start..start + end].fill(b' ');
            assert_eq!(without(&half, &lines).unwrap(), expected);
        }
        // An older copy has only a part of them.
        assert_eq!(without(&text[..start], &lines), None);
    }
}
