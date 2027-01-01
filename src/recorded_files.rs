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

use crate::command_line::may_change_more;
use crate::config::TropsDir;
use crate::deletion;
use crate::files::{self, FoundFile, Stat, stat_as_list};
use crate::git;
use crate::history::Log;
use crate::network_disk;
use crate::record::{Details, FileChange, FileState, Record, RecordId, SessionId, Skipped};
use crate::removed::{Removed, RemovedError};
use crate::root::Root;
use crate::session::{self, SessionError};
use crate::session_log;
use crate::versions;

/// More files would take too long to look at before and after each command.
pub const LIMIT: usize = 1_000;

/// Changes with the meaning of the fields below.
const FORMAT: u32 = 3;

/// A file that changed during so many commands in a row changes all the time, as
/// a log does.
const BUSY: u8 = 5;

/// A log that nobody has written to for this long is only looked at now and
/// then. There can be thousands of them, and on a network disk each look takes
/// time.
const IDLE_AFTER: Duration = Duration::from_secs(24 * 60 * 60);
const LOOK_AT_ALL_EVERY: Duration = Duration::from_secs(10 * 60);

/// This much is read again each time rather than writing the whole list.
const WORTH_KEEPING: u64 = 64 * 1024;

/// How much of what was read is compared, to see that a log has only grown.
const END: u64 = 256;

/// A copy that the list does not need any more may still be wanted by a command
/// that runs. What is kept for a command goes away after the same time.
const COPY_KEPT_FOR: Duration = Duration::from_secs(24 * 60 * 60);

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
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "stat_as_list"
    )]
    pub stat: Option<Stat>,
    /// It was recorded after the list was made, so with the settings of now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_new: bool,
    /// The content ID at that time, if `state` has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
    /// The file as it was found since then, if it was different. There is a copy
    /// of its content, so that it is not read again before each command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub differs: Option<Box<FoundFile>>,
    /// Nothing if nobody has looked yet. Then the disk is not asked again, which
    /// would take time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_network_disk: Option<bool>,
    #[serde(default, skip_serializing_if = "Row::is_empty")]
    row: Row,
}

/// During how many commands in a row the file changed. Only records without the
/// name of the file on the line count.
///
/// The row ends when a command in between finds the file as it was recorded. So
/// a script that is run often does not count as one, but a log does, even if
/// some commands are too short to see it grow.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Row {
    length: u8,
    /// The number of the last command in the row.
    last: u64,
}

impl Row {
    fn is_empty(&self) -> bool {
        self.length == 0
    }

    /// The row after one more record. `known` is the file as it was recorded, and
    /// `before` what it was before this command.
    fn next(&self, known: &FileState, before: Option<&FileState>, command: u64) -> Self {
        // Without the content, nobody can tell.
        let is_same = known.blob.is_some() && Some(known) == before;
        let goes_on = self.last + 1 >= command || !is_same;
        let length = match self.length {
            length if length > 0 && goes_on => length.saturating_add(1),
            _ => 1,
        };
        Self {
            length,
            last: command,
        }
    }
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
            is_new: false,
            hash: None,
            differs: None,
            on_network_disk: None,
            row: Row::default(),
        })
    }

    /// Whether the file changes all the time, so that it is only looked at if a
    /// command names it.
    pub fn is_busy(&self) -> bool {
        self.row.length >= BUSY
    }

    /// Whether this is the same change with another command.
    fn is_repeated_by(&self, record: &Record, file: &FileChange) -> bool {
        file.found.is_some() && self.time == record.time && Some(&self.state) == file.after.as_ref()
    }

    /// Whether the file is as it was recorded, as far as anyone can tell. Without
    /// content IDs, that is the size and the time.
    pub fn is_same(&self, file: &FoundFile) -> bool {
        let state = FileState {
            blob: None,
            ..self.state.clone()
        };
        let same_content = match (self.content_id(), file.content_id()) {
            (Some(recorded), Some(now)) => *recorded == now,
            _ => self.stat.as_ref().is_none_or(|stat| {
                stat.size == file.stat.size && stat.modified == file.stat.modified
            }),
        };
        state == file.state && same_content
    }

    pub(crate) fn content_id(&self) -> Option<&String> {
        self.state.blob.as_ref().or(self.hash.as_ref())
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
    #[serde(with = "stat_as_list")]
    stat: Option<Stat>,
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
    /// Of the lists of what was removed and deleted, which an older version may
    /// have changed, and of the settings that say what is recorded.
    settings: [Option<Stat>; 5],
    /// Of the directory of the logs, if all of them are below. While it stays the
    /// same, there is no new log.
    live: Option<Stat>,
    /// Since 1970, when all logs were looked at.
    looked_at_all: Duration,
    logs: BTreeMap<String, Seen>,
    files: HashMap<String, Recorded>,
    /// How many commands were counted that files are looked at for.
    commands: u64,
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
    /// Which disks are on the network, by their number.
    disks: HashMap<u64, bool>,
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
        let settings = [
            dir.removed(),
            dir.deleted(),
            dir.no_content(),
            dir.content_kept(),
            dir.config(),
        ];
        let settings = settings.map(|path| Stat::of(&path));
        let removed = Removed::load(dir)?;
        // First, so that a log that is added from now on makes a difference.
        let live = Stat::of(&dir.live()).filter(|stat| !stat.is_recent());
        // A list that cannot be read is as good as none.
        let known = fs::read(&path)
            .ok()
            .and_then(|json| serde_json::from_slice::<List>(&json).ok())
            .filter(|list| list.format == FORMAT && list.root == root && list.settings == settings);
        if let Some(mut list) = known
            && let Ok(is_worth_keeping) = list.catch_up(dir, live.clone(), session, &removed)?
        {
            return Ok(Self {
                path,
                list,
                is_worth_keeping,
                recording,
                disks: HashMap::new(),
            });
        }
        Ok(Self {
            path,
            list: List::new(dir, root, settings, live, &removed)?,
            is_worth_keeping: true,
            recording,
            disks: HashMap::new(),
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

    /// Whether one more change makes the file one that changes all the time.
    /// `before` is what it was before the command, whose record is in the logs.
    pub(crate) fn becomes_busy(&self, path: &Path, before: Option<&FileState>) -> bool {
        let file = path.to_str().and_then(|path| self.list.files.get(path));
        file.is_some_and(|file| {
            let row = file.row.next(&file.state, before, self.list.commands);
            row.length == BUSY
        })
    }

    /// Remembers what was found at the path, until the file has other values.
    /// Returns whether it can be trusted. If the file changed just now, it could
    /// change once more without other values.
    pub fn remember(&mut self, path: &str, found: &FoundFile) -> bool {
        let Some(file) = self.list.files.get_mut(path) else {
            return false;
        };
        if found.stat.is_recent() {
            return false;
        }
        if file.is_same(found) {
            file.hash = match file.state.blob {
                Some(_) => None,
                None => found.content_id(),
            };
            file.stat = Some(found.stat.clone());
            file.differs = None;
        } else {
            file.differs = Some(Box::new(FoundFile {
                content: None,
                hash: found.content_id(),
                ..found.clone()
            }));
        }
        self.is_worth_keeping = true;
        true
    }

    /// Whether the file is on a network disk. The disk is only asked once.
    pub(crate) fn is_on_network_disk(&mut self, path: &str, stat: &Stat) -> bool {
        let known = self.list.files.get(path).and_then(|f| f.on_network_disk);
        if let Some(known) = known {
            return known;
        }
        let disks = &mut self.disks;
        let is_on_network = *disks
            .entry(stat.device())
            .or_insert_with(|| network_disk::has(Path::new(path)));
        if let Some(file) = self.list.files.get_mut(path) {
            file.on_network_disk = Some(is_on_network);
            self.is_worth_keeping = true;
        }
        is_on_network
    }

    /// Keeps the content of a file that is not as it was recorded, until the
    /// command that is about to run has ended.
    pub(crate) fn keep_copy(&self, dir: &TropsDir, content: &[u8]) -> io::Result<()> {
        if self.recording.is_none() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let copies = copies(dir);
        create_private(&copies)?;
        let place = copies.join(git::blob_id(content));
        let new = place.with_extension(format!("{}.new", std::process::id()));
        files::write_private(&new, content)?;
        fs::rename(&new, place)
    }

    /// Writes the list down, if that saves work the next time. Nothing is lost
    /// without it, so it gives way to anyone else who does this now.
    pub fn keep(self) -> Result<(), RecordedFilesError> {
        if !self.is_worth_keeping || self.recording.is_none() {
            return Ok(());
        }
        let place = self.path.parent().expect("it is in the trops directory");
        let write = || {
            create_private(place)?;
            let mut options = OpenOptions::new();
            options.create(true).append(true).mode(0o600);
            let lock = options.open(place.join("lock"))?;
            if lock.try_lock().is_err() {
                return Ok(());
            }
            let json = serde_json::to_vec(&self.list).expect("its keys are texts");
            let new = self.path.with_extension("new");
            files::write_private(&new, &json)?;
            fs::rename(&new, &self.path)?;
            self.remove_old_copies(place)
        };
        write().map_err(io_error(&self.path))
    }

    /// Those that another workspace still needs are made again.
    fn remove_old_copies(&self, place: &Path) -> io::Result<()> {
        let entries = match fs::read_dir(place.join(COPIES)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            entries => entries?,
        };
        let differs = self.list.files.values().filter_map(|f| f.differs.as_ref());
        let needed: HashSet<&str> = differs.filter_map(|file| file.hash.as_deref()).collect();
        for entry in entries.flatten() {
            let age = entry.metadata().and_then(|found| found.modified());
            let age = age.ok().and_then(|time| time.elapsed().ok());
            let is_needed = entry
                .file_name()
                .to_str()
                .is_some_and(|n| needed.contains(n));
            if !is_needed && age.is_some_and(|age| age > COPY_KEPT_FOR) {
                // Someone else may be doing the same.
                let _ = fs::remove_file(entry.path());
            }
        }
        Ok(())
    }
}

/// Lets only one command at a time record what it has found. The caller holds
/// `deletion::recording`.
pub(crate) fn one_by_one(dir: &TropsDir) -> io::Result<File> {
    let place = dir.recorded_files();
    create_private(&place)?;
    let mut options = OpenOptions::new();
    options.create(true).append(true).mode(0o600);
    let lock = options.open(place.join("recording"))?;
    lock.lock()?;
    Ok(lock)
}

const COPIES: &str = "copies";

fn copies(dir: &TropsDir) -> PathBuf {
    dir.recorded_files().join(COPIES)
}

/// The content that `keep_copy` has kept. Nothing if it is gone.
pub(crate) fn copy(dir: &TropsDir, hash: &str) -> Option<Vec<u8>> {
    fs::read(copies(dir).join(hash)).ok()
}

pub(crate) fn has_copy(dir: &TropsDir, hash: &str) -> bool {
    copies(dir).join(hash).exists()
}

fn create_private(path: &Path) -> io::Result<()> {
    let mut create = fs::DirBuilder::new();
    create.recursive(true).mode(0o700).create(path)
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
        settings: [Option<Stat>; 5],
        live: Option<Stat>,
        removed: &Removed,
    ) -> Result<Self, RecordedFilesError> {
        let mut list = Self {
            format: FORMAT,
            root,
            settings,
            live: None,
            looked_at_all: now(),
            logs: BTreeMap::new(),
            files: HashMap::new(),
            commands: 0,
            is_cut: false,
        };
        let mut logs = Vec::new();
        let mut is_complete = true;
        for name in names(&dir.live())? {
            logs.extend(list.start(dir, &name)?);
            is_complete &= list.logs.contains_key(&name);
        }
        // One that is only being created is missing.
        list.live = live.filter(|_| is_complete);
        for (path, entry) in versions::last_of_each(&logs, &list.root) {
            list.set(path, Recorded::new(entry.record, entry.file), removed);
        }
        list.find_rows(&logs);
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
            stat: Some(stat),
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
        live: Option<Stat>,
        session: &SessionId,
        removed: &Removed,
    ) -> Result<Result<bool, Outdated>, RecordedFilesError> {
        let is_same_directory = live.is_some() && live == self.live;
        let mut new = Vec::new();
        if !is_same_directory {
            let names = names(&dir.live())?;
            if self.logs.keys().any(|name| !names.contains(name)) {
                return Ok(Err(Outdated));
            }
            new.extend(names.into_iter().filter(|n| !self.logs.contains_key(n)));
        }
        let now = now();
        let session = session.to_string();
        let all = now
            .checked_sub(self.looked_at_all)
            .is_none_or(|age| age >= LOOK_AT_ALL_EVERY);
        if all {
            self.looked_at_all = now;
        }
        let mut is_worth_keeping = all || !new.is_empty();
        let mut added = Vec::new();
        let mut bytes = 0;
        let mut is_complete = true;
        for name in &new {
            added.extend(
                self.start(dir, name)?
                    .into_iter()
                    .flat_map(|log| log.records),
            );
            is_complete &= self.logs.contains_key(name);
        }
        if !is_same_directory {
            self.live = live.filter(|_| is_complete);
            is_worth_keeping |= self.live.is_some();
        }
        for (name, seen) in &mut self.logs {
            let Some(known) = &seen.stat else {
                return Ok(Err(Outdated));
            };
            let modified = Duration::from_secs(known.modified.0.try_into().unwrap_or(0));
            let is_idle = modified + IDLE_AFTER < now;
            if !seen.is_own || (is_idle && !all && *name != session) {
                continue;
            }
            let path = log_path(dir, name);
            let Some(stat) = Stat::of(&path) else {
                return Ok(Err(Outdated));
            };
            if stat == *known {
                continue;
            }
            let Some(text) = seen.read_on(&path, &stat) else {
                return Ok(Err(Outdated));
            };
            bytes += text.len() as u64;
            // The others then look at it again, too.
            is_worth_keeping |= is_idle;
            seen.stat = Some(stat);
            added.extend(session_log::parse(&text).records);
        }
        added.sort_by_key(|record| order(record.time, &record.id));
        for record in &added {
            self.count(record);
            let Details::File(file) = &record.details else {
                continue;
            };
            let known = self.files.get(&file.path);
            let is_newer = known.is_none_or(|known| {
                known.order() < order(record.time, &record.id)
                    && !known.is_repeated_by(record, file)
            });
            if is_newer {
                let row = self.row_after(known, file);
                let recorded = Recorded::new(record, file).map(|file| Recorded {
                    is_new: true,
                    row,
                    ..file
                });
                self.set(&file.path, recorded, removed);
                is_worth_keeping = true;
            }
        }
        self.cut();
        Ok(Ok(is_worth_keeping || bytes >= WORTH_KEEPING))
    }

    fn count(&mut self, record: &Record) {
        if let Details::Command(command) = &record.details
            && may_change_more(&command.command)
        {
            self.commands += 1;
        }
    }

    fn row_after(&self, known: Option<&Recorded>, file: &FileChange) -> Row {
        if file.found.is_none() {
            return Row::default();
        }
        match known {
            Some(known) => known
                .row
                .next(&known.state, file.before.as_ref(), self.commands),
            None => Row {
                length: 1,
                last: self.commands,
            },
        }
    }

    /// Goes through the logs as `catch_up` does, but only for the rows. Logs from
    /// before there were any take no time.
    fn find_rows(&mut self, logs: &[Log]) {
        let is_during = |record: &&Record| matches!(&record.details, Details::File(file) if file.found.is_some());
        let records = || logs.iter().flat_map(|log| &log.records);
        let Some(first) = records().filter(is_during).map(|record| record.time).min() else {
            return;
        };
        let mut records: Vec<&Record> = records().filter(|record| record.time >= first).collect();
        records.sort_by_cached_key(|record| order(record.time, &record.id));
        let mut files: HashMap<&str, Recorded> = HashMap::new();
        for record in records {
            self.count(record);
            let Details::File(file) = &record.details else {
                continue;
            };
            let known = files.get(file.path.as_str());
            if known.is_some_and(|known| known.is_repeated_by(record, file)) {
                continue;
            }
            let row = self.row_after(known, file);
            match Recorded::new(record, file) {
                Some(new) => files.insert(&file.path, Recorded { row, ..new }),
                None => files.remove(file.path.as_str()),
            };
        }
        for (path, file) in files {
            if let Some(known) = self.files.get_mut(path) {
                known.row = file.row;
            }
        }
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
        let before = self.stat.as_ref()?;
        if stat.size <= before.size || !stat.is_same_file(before) {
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
