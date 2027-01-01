//! The newest recorded state of the files that this host recorded, kept in one
//! small file, because reading all logs before each command would take too long.
//!
//! Nothing writes to it when a record is added. Whoever reads it also reads what
//! was added to the logs since then, and keeps the result. So no record depends
//! on it, and those of older versions are found too. Where a log did not only
//! grow, everything is read again. `trops remove` deletes it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::config::TropsDir;
use crate::deletion;
use crate::files::{self, Stat};
use crate::git;
use crate::history::Log;
use crate::record::{Details, FileChange, FileState, Record, RecordId, SessionId, Skipped};
use crate::removed::{Removed, RemovedError};
use crate::root::Root;
use crate::session::{self, SessionError};
use crate::session_log;
use crate::versions;

/// More files would take too long to look at before and after each command.
pub const LIMIT: usize = 1_000;

/// Changes with the meaning of the fields below.
const FORMAT: u32 = 1;

/// A log that nobody has written to for this long is only looked at now and
/// then. There can be thousands of them, and on a network disk each look takes
/// time.
const IDLE_AFTER: Duration = Duration::from_secs(24 * 60 * 60);
const LOOK_AT_ALL_EVERY: Duration = Duration::from_secs(10 * 60);

/// This much is read again each time rather than writing the whole list.
const WORTH_KEEPING: u64 = 64 * 1024;

/// How much of what was read is compared, to see that a log has only grown.
const END: u64 = 256;

/// A file can change again without another time if this is too short.
const CLOCK_STEP: Duration = Duration::from_millis(20);

#[derive(Debug, thiserror::Error)]
pub enum RecordedFilesError {
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error(transparent)]
    Removed(#[from] RemovedError),
}

/// A file as it was recorded last.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recorded {
    /// The record that this is from.
    pub id: RecordId,
    pub time: Timestamp,
    pub state: FileState,
    /// Why `state` has no content ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped: Option<Skipped>,
    /// While the file has these values, it is as it was recorded. Nothing if
    /// nobody has compared it since then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stat: Option<Stat>,
}

impl Recorded {
    /// Nothing for a file that is not on the list: one that was deleted, or
    /// whose content the user does not want.
    fn new(record: &Record, file: &FileChange) -> Option<Self> {
        if file.skipped == Some(Skipped::NoContent) {
            return None;
        }
        Some(Self {
            id: record.id.clone(),
            time: record.time,
            state: file.after.clone()?,
            skipped: file.skipped.clone(),
            stat: None,
        })
    }

    fn order(&self) -> (Timestamp, String, u64) {
        order(self.time, &self.id)
    }
}

fn order(time: Timestamp, id: &RecordId) -> (Timestamp, String, u64) {
    (time, id.session.to_string(), id.number)
}

/// How far a log was read.
#[derive(Debug, Serialize, Deserialize)]
struct Seen {
    stat: Stat,
    /// Up to the end of the last whole line.
    read: u64,
    /// The hash of the last bytes before that.
    end: String,
    /// Whether it belongs to this root.
    is_own: bool,
}

/// The content of the file.
#[derive(Debug, Serialize, Deserialize)]
struct List {
    format: u32,
    root: Root,
    /// Of the lists of what was removed and deleted. An older version may have
    /// changed them.
    removals: [Option<Stat>; 2],
    /// Since 1970, when all logs were looked at.
    looked_at_all: Duration,
    logs: BTreeMap<String, Seen>,
    files: HashMap<String, Recorded>,
    /// There were more files than the limit.
    is_cut: bool,
}

/// The list, up to date with the logs. Meanwhile, nothing is deleted from them.
#[derive(Debug)]
pub struct RecordedFiles {
    path: PathBuf,
    list: List,
    is_worth_keeping: bool,
    /// Without it, the list cannot be kept: someone is deleting records, and
    /// they could come back with it.
    recording: Option<File>,
}

/// The list does not fit the logs any more.
struct Outdated;

impl RecordedFiles {
    /// The files of the host, user and workspace of this session.
    pub fn load(dir: &TropsDir, session: &SessionId) -> Result<Self, RecordedFilesError> {
        let root = session::root(dir, session)?;
        // Not waiting, because this runs before a command.
        let recording = deletion::try_recording(dir).ok();
        let path = dir.recorded_files().join(format!("{}.json", root.folder()));
        let removals = [dir.removed(), dir.deleted()].map(|path| Stat::of(&path));
        let removed = Removed::load(dir)?;
        let logs = names(&dir.live())?;

        // A list that cannot be read is as good as none.
        let known = fs::read(&path)
            .ok()
            .and_then(|json| serde_json::from_slice::<List>(&json).ok())
            .filter(|list| list.format == FORMAT && list.root == root && list.removals == removals);
        if let Some(mut list) = known
            && let Ok(is_worth_keeping) = list.catch_up(dir, &logs, session, &removed)?
        {
            return Ok(Self {
                path,
                list,
                is_worth_keeping,
                recording,
            });
        }
        Ok(Self {
            path,
            list: List::new(dir, root, removals, &logs, &removed)?,
            is_worth_keeping: true,
            recording,
        })
    }

    /// By their full path, in no special order.
    pub fn files(&self) -> &HashMap<String, Recorded> {
        &self.list.files
    }

    /// Whether files are missing, because there are more than the limit. Those
    /// that changed last are here.
    pub fn is_cut(&self) -> bool {
        self.list.is_cut
    }

    /// Remembers that the file is as it was recorded while it has these values.
    /// Ignored if it changed just now, because it could change once more without
    /// other values.
    pub fn remember_unchanged(&mut self, path: &str, stat: Stat) {
        let (seconds, nanoseconds) = stat.changed;
        let changed = Duration::new(
            seconds.try_into().unwrap_or(0),
            nanoseconds.try_into().unwrap_or(0),
        );
        if changed + CLOCK_STEP >= now() {
            return;
        }
        if let Some(file) = self.list.files.get_mut(path)
            && file.stat.as_ref() != Some(&stat)
        {
            file.stat = Some(stat);
            self.is_worth_keeping = true;
        }
    }

    /// Writes the list down, if that saves work the next time. Nothing is lost
    /// without it, so it gives way to anyone else who does this now.
    pub fn keep(self) -> Result<(), RecordedFilesError> {
        if !self.is_worth_keeping || self.recording.is_none() {
            return Ok(());
        }
        let place = self.path.parent().expect("it is in the trops directory");
        let write = || {
            let mut create = fs::DirBuilder::new();
            create.recursive(true).mode(0o700).create(place)?;
            let mut options = OpenOptions::new();
            options.create(true).append(true).mode(0o600);
            let lock = options.open(place.join("lock"))?;
            if lock.try_lock().is_err() {
                return Ok(());
            }
            let json = serde_json::to_vec(&self.list).expect("its keys are texts");
            let new = self.path.with_extension("new");
            files::write_private(&new, &json)?;
            fs::rename(&new, &self.path)
        };
        write().map_err(io_error(&self.path))
    }
}

/// Deletes the lists of all workspaces, because they can name what is deleted
/// from the records. The caller holds `deletion::no_recording`.
pub(crate) fn forget(dir: &TropsDir) -> io::Result<()> {
    match fs::remove_dir_all(dir.recorded_files()) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

impl List {
    /// Reads all logs.
    fn new(
        dir: &TropsDir,
        root: Root,
        removals: [Option<Stat>; 2],
        names: &HashSet<String>,
        removed: &Removed,
    ) -> Result<Self, RecordedFilesError> {
        let mut list = Self {
            format: FORMAT,
            root,
            removals,
            looked_at_all: now(),
            logs: BTreeMap::new(),
            files: HashMap::new(),
            is_cut: false,
        };
        let mut logs = Vec::new();
        for name in names {
            logs.extend(list.start(dir, name)?);
        }
        for (path, entry) in versions::last_of_each(&logs, &list.root) {
            list.set(path, Recorded::new(entry.record, entry.file), removed);
        }
        list.cut();
        Ok(list)
    }

    /// Reads a log for the first time. Nothing if it belongs to another root, or
    /// if it is only being created.
    fn start(&mut self, dir: &TropsDir, name: &str) -> Result<Option<Log>, RecordedFilesError> {
        let path = log_path(dir, name);
        // First, so that what is added from now on makes a difference.
        let (Some(stat), Ok(mut text)) = (Stat::of(&path), fs::read(&path)) else {
            return Ok(None);
        };
        text.truncate(whole_lines(&text));
        let contents = session_log::parse(&text);
        let Some(log) = Log::new(contents.records, contents.unreadable) else {
            return Ok(None);
        };
        let is_own = versions::is_of(&log, &self.root);
        let seen = Seen {
            stat,
            read: text.len() as u64,
            end: hash_of_end(&text),
            is_own,
        };
        self.logs.insert(name.to_owned(), seen);
        Ok(is_own.then_some(log))
    }

    /// Reads what was added to the logs. Returns whether the list should be
    /// written down.
    fn catch_up(
        &mut self,
        dir: &TropsDir,
        names: &HashSet<String>,
        session: &SessionId,
        removed: &Removed,
    ) -> Result<Result<bool, Outdated>, RecordedFilesError> {
        if self.logs.keys().any(|name| !names.contains(name)) {
            return Ok(Err(Outdated));
        }
        let now = now();
        let session = session.to_string();
        let all = now
            .checked_sub(self.looked_at_all)
            .is_none_or(|age| age >= LOOK_AT_ALL_EVERY);
        if all {
            self.looked_at_all = now;
        }
        let mut is_worth_keeping = all;
        let mut added = Vec::new();
        let mut bytes = 0;
        for name in names {
            let Some(seen) = self.logs.get_mut(name) else {
                added.extend(
                    self.start(dir, name)?
                        .into_iter()
                        .flat_map(|log| log.records),
                );
                is_worth_keeping = true;
                continue;
            };
            let modified = Duration::from_secs(seen.stat.modified.0.try_into().unwrap_or(0));
            let is_idle = modified + IDLE_AFTER < now;
            if !seen.is_own || (is_idle && !all && *name != session) {
                continue;
            }
            let path = log_path(dir, name);
            let Some(stat) = Stat::of(&path) else {
                return Ok(Err(Outdated));
            };
            if stat == seen.stat {
                continue;
            }
            let Some(text) = seen.read_on(&path, &stat) else {
                return Ok(Err(Outdated));
            };
            bytes += text.len() as u64;
            // The others then look at it again, too.
            is_worth_keeping |= is_idle;
            seen.stat = stat;
            added.extend(session_log::parse(&text).records);
        }
        added.sort_by_key(|record| order(record.time, &record.id));
        for record in &added {
            let Details::File(file) = &record.details else {
                continue;
            };
            let is_newer = self
                .files
                .get(&file.path)
                .is_none_or(|known| known.order() < order(record.time, &record.id));
            if is_newer {
                self.set(&file.path, Recorded::new(record, file), removed);
                is_worth_keeping = true;
            }
        }
        self.cut();
        Ok(Ok(is_worth_keeping || bytes >= WORTH_KEEPING))
    }

    fn set(&mut self, path: &str, file: Option<Recorded>, removed: &Removed) {
        match file.filter(|_| !removed.contains(Path::new(path))) {
            Some(file) => {
                self.files.insert(path.to_owned(), file);
            }
            None => {
                self.files.remove(path);
            }
        }
    }

    fn cut(&mut self) {
        if self.files.len() <= LIMIT {
            return;
        }
        self.is_cut = true;
        let mut times: Vec<_> = self.files.values().map(Recorded::order).collect();
        times.sort_unstable();
        let first = times.swap_remove(times.len() - LIMIT);
        self.files.retain(|_, file| file.order() >= first);
    }
}

impl Seen {
    /// The whole lines that were added. Nothing if the log has not only grown.
    fn read_on(&mut self, path: &Path, stat: &Stat) -> Option<Vec<u8>> {
        if stat.size <= self.stat.size || !stat.is_same_file(&self.stat) {
            return None;
        }
        let known = self.read.min(END);
        let mut file = File::open(path).ok()?;
        file.seek(SeekFrom::Start(self.read - known)).ok()?;
        let mut text = Vec::new();
        file.read_to_end(&mut text).ok()?;
        let known = usize::try_from(known).ok()?;
        if text.len() < known || hash_of_end(&text[..known]) != self.end {
            return None;
        }
        text.truncate(known + whole_lines(&text[known..]));
        self.end = hash_of_end(&text);
        let added = text.split_off(known);
        self.read += added.len() as u64;
        Some(added)
    }
}

/// How long the text is without a last line that is still being written.
fn whole_lines(text: &[u8]) -> usize {
    let end = text.iter().rposition(|byte| *byte == b'\n');
    end.map_or(0, |end| end + 1)
}

fn hash_of_end(text: &[u8]) -> String {
    let start = text.len().saturating_sub(END as usize);
    git::blob_id(&text[start..])
}

fn log_path(dir: &TropsDir, name: &str) -> PathBuf {
    dir.live().join(format!("{name}.jsonl"))
}

/// The names of the logs, without their ending.
fn names(live: &Path) -> Result<HashSet<String>, RecordedFilesError> {
    let mut names = HashSet::new();
    for entry in fs::read_dir(live).map_err(io_error(live))? {
        let path = PathBuf::from(entry.map_err(io_error(live))?.file_name());
        if path.extension() == Some(OsStr::new("jsonl"))
            && let Some(name) = path.file_stem().and_then(OsStr::to_str)
        {
            names.insert(name.to_owned());
        }
    }
    Ok(names)
}

fn now() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

fn io_error(path: &Path) -> impl FnOnce(io::Error) -> RecordedFilesError {
    let path = path.to_owned();
    |source| RecordedFilesError::Io { path, source }
}
