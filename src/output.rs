//! Stores the output of a command that was run through `trops capture`.
//!
//! The command is recorded when its line has ended, as always. Until then the
//! output waits in the trops directory, and the new record then refers to it.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use regex::bytes::Regex;
use serde::{Deserialize, Serialize};

use crate::capture::Copy;
use crate::config::TropsDir;
use crate::deletion;
use crate::files::{FileError, Store};
use crate::git::{GitError, Repo};
use crate::mask::mask;
use crate::record::{Actor, Details, Output, RecordId, SessionId};
use crate::session::{self, SessionError};
use crate::session_log::{self, LogError};

/// Where a long output is cut, half a secret may be left, and it would not be
/// recognized. So this much more is read, and dropped after masking.
const MARGIN: usize = 64 * 1024;

/// The time between the end of a command and the start of its recording, if
/// nothing better is known. On a busy computer, it can be much longer.
const DELAY: Duration = Duration::from_millis(300);

/// The times are rounded to milliseconds.
const ROUNDING: Duration = Duration::from_millis(2);

#[derive(Debug, thiserror::Error)]
pub enum OutputError {
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("cannot understand {}: {source}", path.display())]
    Broken {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error(transparent)]
    File(#[from] FileError),
    #[error(transparent)]
    Git(#[from] GitError),
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error(transparent)]
    Log(#[from] LogError),
}

/// An empty copy with room for an output of `limit` bytes.
pub fn copy(limit: usize) -> Copy {
    Copy::new(limit / 2 + MARGIN)
}

/// What is kept of an output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Text {
    pub text: String,
    /// How much was printed.
    pub bytes: u64,
    pub omitted: u64,
    pub masked: u64,
}

impl Text {
    /// Masks the output, and cuts it to at most `limit` bytes.
    pub fn new(mut copy: Copy, limit: usize) -> Self {
        let bytes = copy.total;
        let is_cut = copy.is_cut();
        let end = copy.end.make_contiguous();
        let (start, end) = if is_cut {
            let (start, end) = (mask(&plain(&copy.start)).text, mask(&plain(end)).text);
            let start = cut(&start, ..start.len().saturating_sub(MARGIN)).to_owned();
            let end = cut(&end, MARGIN.min(end.len())..).to_owned();
            (start, end)
        } else {
            copy.start.extend_from_slice(end);
            let masked = mask(&plain(&copy.start));
            if masked.text.len() <= limit {
                return Self {
                    text: masked.text,
                    bytes,
                    omitted: 0,
                    masked: masked.count,
                };
            }
            (masked.text.clone(), masked.text)
        };
        let half = limit / 2;
        let start = cut(&start, ..half.min(start.len()));
        let end = cut(&end, end.len().saturating_sub(half)..);
        let kept = (start.len() + end.len()) as u64;
        let omitted = bytes.saturating_sub(kept);
        Self {
            bytes,
            omitted,
            masked: [start, end]
                .map(|part| part.matches("[masked]").count() as u64)
                .iter()
                .sum(),
            text: format!("{start}\n[trops left out {omitted} bytes here]\n{end}"),
        }
    }
}

/// Like indexing, but never inside a character.
fn cut(text: &str, range: impl std::ops::RangeBounds<usize>) -> &str {
    use std::ops::Bound::{Excluded, Included, Unbounded};
    let start = match range.start_bound() {
        Included(start) | Excluded(start) => text.ceil_char_boundary(*start),
        Unbounded => 0,
    };
    let end = match range.end_bound() {
        Included(end) | Excluded(end) => text.floor_char_boundary(*end),
        Unbounded => text.len(),
    };
    &text[start.min(end)..end]
}

/// The text without colours and other instructions for the terminal. They
/// make it hard to read, and could hide a secret from the masking.
fn plain(output: &[u8]) -> String {
    static ESCAPES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?s-u)\x1b\[[0-?]*[ -/]*[@-~]",
            // Titles and links, up to their end mark
            r"|\x1b[\]PX^_][^\x07\x1b]*(?:\x07|\x1b\\)",
            r"|\x1b[ -/]*[0-~]",
        ))
        .expect("the pattern is valid")
    });
    let text = ESCAPES.replace_all(output, &b""[..]);
    let text = String::from_utf8_lossy(&text).replace("\r\n", "\n");
    let lines: Vec<&str> = text
        .split('\n')
        // A progress bar writes over its line again and again.
        .map(|line| {
            let line = line.trim_end_matches('\r');
            line.rsplit('\r').next().unwrap_or(line)
        })
        .collect();
    lines.join("\n")
}

#[derive(Debug, Serialize, Deserialize)]
struct Waiting {
    /// Since 1970.
    time: Duration,
    output: Text,
}

/// Keeps the output until the command is recorded.
pub fn wait(dir: &TropsDir, session: &SessionId, output: Text) -> Result<(), OutputError> {
    let place = dir.waiting_output(session);
    let mut create = DirBuilder::new();
    create.recursive(true).mode(0o700);
    create.create(&place).map_err(io_error(&place))?;
    let time = now();
    // In the order of time, also when sorted as text.
    let path = place.join(format!(
        "{:020}-{}.json",
        time.as_nanos(),
        std::process::id()
    ));
    let json = serde_json::to_vec(&Waiting { time, output }).expect("it has no odd keys");
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .and_then(|mut file| file.write_all(&json))
        .map_err(io_error(&path))
}

/// Drops what was kept for a line that was not recorded.
pub fn forget(dir: &TropsDir, session: &SessionId) -> Result<(), OutputError> {
    let place = dir.waiting_output(session);
    match fs::remove_dir_all(&place) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(io_error(&place)(error)),
        _ => Ok(()),
    }
}

/// When a command started that has just ended, since 1970. `known` is what the
/// shell or the hook before the command says.
pub fn start(ran_for: Duration, known: Option<Duration>) -> Duration {
    let latest = now().saturating_sub(ran_for + DELAY);
    known.map_or(latest, |known| latest.min(known.saturating_sub(ROUNDING)))
}

/// Records the output that was kept since this command started.
///
/// Some AI tools do not say when that was. Then the newest outputs are
/// taken, one for each `trops capture` in the line.
pub fn attach(
    dir: &TropsDir,
    actor: &Actor,
    command: &RecordId,
    line: &str,
    started: Option<Duration>,
) -> Result<(), OutputError> {
    let place = dir.waiting_output(&command.session);
    let entries = match fs::read_dir(&place) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        entries => entries.map_err(io_error(&place))?,
    };
    let mut paths = Vec::new();
    for entry in entries {
        paths.push(entry.map_err(io_error(&place))?.path());
    }
    paths.sort();
    let mut waiting = Vec::new();
    for path in paths {
        let json = fs::read(&path).map_err(io_error(&path))?;
        let output: Waiting =
            serde_json::from_slice(&json).map_err(|source| OutputError::Broken {
                path: path.clone(),
                source,
            })?;
        waiting.push((path, output));
    }

    // Each `trops capture` in the line has kept one, however long it took until
    // now. One in a script is only found by its time.
    let captures = line.matches("trops capture").count();
    let mut first = waiting.len().saturating_sub(captures);
    if let Some(started) = started {
        first = first.min(waiting.partition_point(|(_, output)| output.time < started));
    }
    for (index, (path, output)) in waiting.into_iter().enumerate() {
        // An older one belongs to a line that was not recorded, for example
        // because the shell keeps it out of its history.
        if index >= first {
            record(dir, actor, command, output.output)?;
        } else if started.is_none() {
            continue;
        }
        fs::remove_file(&path).map_err(io_error(&path))?;
    }
    Ok(())
}

/// Adds a record for an output. The command was recorded before.
pub fn record(
    dir: &TropsDir,
    actor: &Actor,
    command: &RecordId,
    output: Text,
) -> Result<(), OutputError> {
    let session = &command.session;
    let _recording = deletion::recording(dir).map_err(io_error(&dir.recording_lock()))?;
    // First, so that the record never points to something that is missing. The
    // file is committed later, because its name is the ID of the record.
    let blob = Repo::new(dir.repo()).store(output.text.as_bytes())?;
    let details = Details::Output(Output {
        of: command.clone(),
        blob,
        bytes: output.bytes,
        omitted: output.omitted,
        masked: output.masked,
    });
    let id = session::append(dir, session.clone(), actor.clone(), details)?;
    let (first, _) = session_log::first(&dir.live_log(session))?;
    let root = session::root(dir, session)?;
    let month = first.time.strftime("%Y-%m").to_string();
    let place = Path::new("output").join(month).join(format!("{id}.txt"));
    let store = Store::new(dir, &root);
    let message = format!("Record the output of {command}");
    store.save_own(&place, output.text.as_bytes(), &message)?;
    Ok(())
}

fn now() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

fn io_error(path: &Path) -> impl FnOnce(io::Error) -> OutputError {
    let path = path.to_owned();
    |source| OutputError::Io { path, source }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(output: &[u8], limit: usize) -> Text {
        let mut copy = copy(limit);
        copy.add(output);
        Text::new(copy, limit)
    }

    #[test]
    fn colours_and_progress_bars_are_removed() {
        let output =
            b"\x1b[1;31mred\x1b[0m \x1b]0;title\x07x\r\n 1%\r 50%\r100%\r\n\x1b(Bend\x1b[K";
        assert_eq!(text(output, 1000).text, "red x\n100%\nend");
        // A colour in the middle does not hide a secret.
        let secret = text(b"password\x1b[0m: \x1b[31mhunter2\x1b[0m\n", 1000);
        assert_eq!(secret.text, "password: [masked]\n");
        assert_eq!((secret.masked, secret.bytes, secret.omitted), (1, 31, 0));
    }

    #[test]
    fn a_long_output_keeps_its_start_and_end() {
        for lines in [300, 30_000, 300_000] {
            let output: String = (0..lines).map(|n| format!("line {n}\n")).collect();
            let kept = text(output.as_bytes(), 1000);
            let mark = format!("\n[trops left out {} bytes here]\n", output.len() - 1000);
            let (start, end) = kept.text.split_once(&mark).unwrap();
            assert!(output.starts_with(start) && output.ends_with(end));
            assert_eq!((start.len(), end.len()), (500, 500));
            assert_eq!(kept.omitted, output.len() as u64 - 1000);
            assert_eq!(kept.bytes, output.len() as u64);
        }
        assert_eq!(text(&[b'a'; 1000], 1000).omitted, 0);
    }

    /// Wherever the output is cut, no part of a secret stays.
    #[test]
    fn a_secret_at_the_cut_is_masked() {
        let limit = 1000;
        for place in [limit / 2, limit / 2 + MARGIN] {
            for shift in 0..40 {
                let before = "x".repeat(place - shift - 1) + "\n";
                let line = "password=hunter2hunter2\n";
                let after = "y\n".repeat(200_000);
                let forwards = text((before.clone() + line + &after).as_bytes(), limit);
                assert!(!forwards.text.contains("hun"), "{place} {shift}");
                let backwards = text((after + line + &before).as_bytes(), limit);
                assert!(!backwards.text.contains("ter2"), "{place} {shift}");
            }
        }
    }
}
