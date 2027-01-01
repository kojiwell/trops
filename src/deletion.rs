//! Deletes records of files with their content, and single records by their ID.
//!
//! This is the only thing that changes what was recorded. The line of a deleted
//! record is overwritten with spaces, and the numbers of the others stay. The
//! commits that were not sent yet are replaced by copies without the content.
//! The ones that were sent stay, and a new commit takes the files away.
//!
//! What is to be deleted is written down first. If trops is stopped, the next
//! `trops remove` or sync does all of it again, which changes nothing where it
//! was done already.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::{Config, ConfigError, TropsDir};
use crate::files::place_below_files;
use crate::git::{self, Filter, GitError, Repo};
use crate::history;
use crate::record::{Details, FileChange, Output, Record, RecordId, Target};
use crate::recorded_files;
use crate::removed::{self, Item, RemovedError, place_of};
use crate::root::Root;
use crate::secret_files::resolve;
use crate::session_log::{self, Lines, LogError};
use crate::sync::{self, SyncError};
use crate::users;

#[derive(Debug, thiserror::Error)]
pub enum DeletionError {
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("cannot read what was to be deleted: {}: {source}", path.display())]
    Broken {
        path: PathBuf,
        source: serde_json::Error,
    },
    /// Why each of these records cannot be deleted.
    #[error("{}", .0.join("\ntrops: "))]
    Refused(Vec<String>),
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Git(#[from] GitError),
    #[error(transparent)]
    Log(#[from] LogError),
    #[error(transparent)]
    Removed(#[from] RemovedError),
    #[error(transparent)]
    Sync(#[from] Box<SyncError>),
}

/// Held while a file or an output is recorded, from the moment when trops looks
/// at what may be recorded. Meanwhile, nothing is deleted.
pub fn recording(dir: &TropsDir) -> io::Result<File> {
    let file = open_lock(dir)?;
    file.lock_shared()?;
    Ok(file)
}

/// The same as `recording`, but fails if something is being deleted.
pub(crate) fn try_recording(dir: &TropsDir) -> io::Result<File> {
    let file = open_lock(dir)?;
    file.try_lock_shared()?;
    Ok(file)
}

/// Waits until nothing is being recorded, and keeps it like this. It comes after
/// the lock of the sync, and before that of the repository.
pub(crate) fn no_recording(dir: &TropsDir) -> io::Result<File> {
    let file = open_lock(dir)?;
    file.lock()?;
    Ok(file)
}

fn open_lock(dir: &TropsDir) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true).mode(0o600);
    options.open(dir.recording_lock())
}

/// What was deleted. It stays here if the records are shared, because a sync
/// must not send it to another repository.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Deleted {
    /// Not everything is done yet.
    is_unfinished: bool,
    /// Full paths, as in the records.
    files: BTreeSet<String>,
    directories: BTreeSet<String>,
    /// The deleted records of each session, of any kind. Versions up to
    /// 1.0.0-alpha.19 delete these lines too, but not the files of outputs, and
    /// the whole line of a request.
    lines: BTreeMap<String, Lines>,
}

impl Deleted {
    fn load(dir: &TropsDir) -> Result<Option<Self>, DeletionError> {
        let path = dir.deleted();
        match fs::read(&path) {
            Ok(json) => serde_json::from_slice(&json)
                .map(Some)
                .map_err(|source| DeletionError::Broken { path, source }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(source) => Err(DeletionError::Io { path, source }),
        }
    }

    fn save(&self, dir: &TropsDir) -> Result<(), DeletionError> {
        let path = dir.deleted();
        let new = path.with_extension("new");
        let json = serde_json::to_vec(self).expect("its keys are texts and numbers");
        let write = || {
            let mut options = OpenOptions::new();
            options.write(true).create(true).truncate(true).mode(0o600);
            let mut file = options.open(&new)?;
            file.write_all(&json)?;
            // Before anything is deleted, also if the computer stops.
            file.sync_all()?;
            fs::rename(&new, &path)
        };
        write().map_err(io_error(&path))
    }

    fn add(&mut self, plan: &Plan) {
        self.files.extend(plan.files.keys().cloned());
        for item in &plan.items {
            if let Item::Directory(path) = item {
                let real = resolve(path).unwrap_or_else(|_| path.clone());
                for path in [path, &real] {
                    self.directories.insert(path.to_string_lossy().into_owned());
                }
            }
        }
        for (session, lines) in &plan.lines {
            let known = self.lines.entry(session.clone()).or_default();
            known.extend(lines);
        }
    }

    fn has(&self, id: &RecordId) -> bool {
        let lines = self.lines.get(&id.session.to_string());
        lines.is_some_and(|lines| lines.contains_key(&id.number))
    }

    fn filter(&self, folders: Vec<String>, used: HashSet<(String, String)>) -> Filter {
        let place = |path: &String| {
            let place = place_below_files(Path::new(path));
            place.to_string_lossy().into_owned()
        };
        Filter {
            folders,
            files: self.files.iter().map(place).collect(),
            directories: self.directories.iter().map(place).collect(),
            used,
            lines: self.lines.clone(),
        }
    }
}

/// A log of this host and user, in any workspace.
struct OwnLog {
    session: String,
    root: Root,
    path: PathBuf,
    /// In the repository.
    place: PathBuf,
    text: Vec<u8>,
}

impl OwnLog {
    fn files(&self) -> Vec<FileChange> {
        let records = session_log::parse(&self.text).records.into_iter();
        let files = records.filter_map(|record| match record.details {
            Details::File(file) => Some(file),
            _ => None,
        });
        files.collect()
    }
}

/// The logs that belong to the list of removed files. One that is only in the
/// repository is read there.
fn own_logs(dir: &TropsDir) -> Result<Vec<OwnLog>, DeletionError> {
    let host = Config::read(&dir.config())?.host;
    let user = users::user_name(users::current_id());
    let mut places = sync::logs(&dir.live()).map_err(Box::new)?;
    let mut seen: HashSet<PathBuf> = places.iter().map(|log| log.place.clone()).collect();
    for root in sync::own_roots(dir).map_err(Box::new)? {
        let logs = dir.repo().join(root.folder()).join("logs");
        let months = match fs::read_dir(&logs) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            months => months.map_err(io_error(&logs))?,
        };
        for month in months {
            let month = month.map_err(io_error(&logs))?.path();
            let copies = sync::logs(&month).map_err(Box::new)?;
            places.extend(
                copies
                    .into_iter()
                    .filter(|log| seen.insert(log.place.clone())),
            );
        }
    }
    let own = places
        .into_iter()
        .filter(|log| log.root.host == host && log.root.user == user);
    own.map(|log| {
        let name = log.place.file_stem().unwrap_or_default();
        Ok(OwnLog {
            session: name.to_string_lossy().into_owned(),
            text: fs::read(&log.path).map_err(io_error(&log.path))?,
            root: log.root,
            path: log.path,
            place: log.place,
        })
    })
    .collect()
}

/// Which paths belong to the items. A directory also has the files that were
/// recorded by another name of it.
struct Matcher {
    files: HashSet<String>,
    directories: Vec<(PathBuf, PathBuf)>,
    /// The same path is often in many records.
    known: HashMap<String, bool>,
}

impl Matcher {
    fn new(items: &[Item]) -> Self {
        let mut matcher = Self {
            files: HashSet::new(),
            directories: Vec::new(),
            known: HashMap::new(),
        };
        for item in items {
            match item {
                Item::File(path) => {
                    let path = path.to_string_lossy().into_owned();
                    matcher.files.insert(path);
                }
                Item::Directory(path) => {
                    let real = resolve(path).unwrap_or_else(|_| path.clone());
                    matcher.directories.push((path.clone(), real));
                }
            }
        }
        matcher
    }

    fn has(&mut self, name: &str) -> bool {
        if self.files.contains(name) {
            return true;
        }
        if self.directories.is_empty() {
            return false;
        }
        if let Some(known) = self.known.get(name) {
            return *known;
        }
        let path = Path::new(name);
        let place = place_of(path);
        let mut directories = self.directories.iter();
        let is_below =
            directories.any(|(given, real)| path.starts_with(given) || place.starts_with(real));
        self.known.insert(name.to_owned(), is_below);
        is_below
    }
}

/// A record that the user has named by its ID.
#[derive(Debug)]
pub struct Chosen {
    /// A command, an output, a note or a request.
    pub record: Record,
    /// What was kept of the output of a command. It is deleted with it.
    pub outputs: Vec<(RecordId, Output)>,
}

/// What `trops remove` deletes.
#[derive(Debug, Default)]
pub struct Plan {
    items: Vec<Item>,
    /// In the order in which they were given.
    pub chosen: Vec<Chosen>,
    /// Of these, nothing is left that could be deleted.
    pub gone: Vec<RecordId>,
    /// The files that the chosen commands changed. Their records stay.
    pub changed: BTreeSet<String>,
    /// Other records with the same text as a chosen one. They stay.
    pub same: Vec<RecordId>,
    /// How many records each file has.
    pub files: BTreeMap<String, usize>,
    pub records: usize,
    /// How many commands have the name of such a file. They stay.
    pub commands: usize,
    /// Some of it may be in a shared repository.
    pub is_sent: bool,
    /// No other file is in the records of this host.
    pub is_everything: bool,
    lines: BTreeMap<String, Lines>,
}

impl Plan {
    /// Whether there is nothing to delete.
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }
}

/// Finds out what would be deleted, and changes nothing. If one of the records
/// cannot be deleted, none is.
pub fn plan(dir: &TropsDir, items: &[Item], ids: &[RecordId]) -> Result<Plan, DeletionError> {
    let earlier = Deleted::load(dir)?.unwrap_or_default();
    plan_with(dir, items, ids, &earlier)
}

/// `earlier` is what was to be deleted before.
fn plan_with(
    dir: &TropsDir,
    items: &[Item],
    ids: &[RecordId],
    earlier: &Deleted,
) -> Result<Plan, DeletionError> {
    let logs = &own_logs(dir)?;
    let mut plan = Plan {
        items: items.to_owned(),
        ..Plan::default()
    };
    choose(dir, ids, earlier, logs, &mut plan)?;
    choose_files(items, logs, &mut plan);
    if !plan.is_empty() {
        plan.is_sent = is_sent(dir, logs, &plan)?;
    }
    Ok(plan)
}

/// Finds the records that were named by their ID.
fn choose(
    dir: &TropsDir,
    ids: &[RecordId],
    earlier: &Deleted,
    logs: &[OwnLog],
    plan: &mut Plan,
) -> Result<(), DeletionError> {
    if ids.is_empty() {
        return Ok(());
    }
    let parsed: Vec<Vec<Record>> = logs
        .iter()
        .map(|log| session_log::parse(&log.text).records)
        .collect();
    let mut seen = HashSet::new();
    let mut refused = Vec::new();
    for id in ids.iter().filter(|id| seen.insert(*id)) {
        let session = id.session.to_string();
        let own = logs.iter().position(|log| log.session == session);
        let record = own.and_then(|own| parsed[own].iter().find(|record| record.id == *id));
        let (Some(own), Some(record)) = (own, record) else {
            let is_gone = || session_log::is_empty_line(&logs[own?].text, id.number).then_some(());
            if earlier.has(id) || is_gone().is_some() {
                plan.gone.push(id.clone());
            } else {
                refused.push(not_here(dir, id)?);
            }
            continue;
        };
        let text = &logs[own].text;
        let mut outputs = Vec::new();
        let mut lines = Lines::new();
        match &record.details {
            Details::Command(_) => {
                for record in &parsed[own] {
                    if let Details::Output(output) = &record.details
                        && output.of == *id
                    {
                        outputs.push((record.id.clone(), output.clone()));
                    }
                    if let Details::File(file) = &record.details
                        && file.of.as_ref() == Some(id)
                    {
                        plan.changed.insert(file.path.clone());
                    }
                }
                let is_wanted = |found: &Record| {
                    found.id == *id || outputs.iter().any(|(output, _)| *output == found.id)
                };
                lines = session_log::lines_of(text, is_wanted);
            }
            Details::Output(_) | Details::Note(_) => {
                lines = session_log::lines_of(text, |found| found.id == *id);
            }
            Details::Request(_) => match session_log::words_of(text, id.number) {
                Some(words) => {
                    lines.insert(id.number, words);
                }
                None => {
                    plan.gone.push(id.clone());
                    continue;
                }
            },
            Details::Session(_) => refused.push(format!(
                "{id} is the start of a session, and cannot be deleted"
            )),
            Details::Tag(tag) => {
                let of = match &tag.of {
                    Target::Session(session) => session.to_string(),
                    Target::Record(record) => record.to_string(),
                };
                refused.push(format!(
                    "{id} is a change of tags, and cannot be deleted. To take a tag off: trops tag --id {of} --remove <tag>"
                ));
            }
            Details::File(file) => refused.push(format!(
                "{id} is a change of a file. All records of this file can only be deleted together: trops remove {}",
                crate::diff::visible(&file.path)
            )),
        }
        plan.lines.entry(session).or_default().extend(lines);
        plan.chosen.push(Chosen {
            record: record.clone(),
            outputs,
        });
    }
    if !refused.is_empty() {
        return Err(DeletionError::Refused(refused));
    }
    // An output is deleted only once if its command was named, too.
    let with_command: HashSet<RecordId> = plan
        .chosen
        .iter()
        .flat_map(|chosen| chosen.outputs.iter().map(|(id, _)| id.clone()))
        .collect();
    plan.chosen
        .retain(|chosen| !with_command.contains(&chosen.record.id));

    let others = parsed.iter().flatten().filter(|record| {
        let mut chosen = plan.chosen.iter();
        !seen.contains(&record.id) && chosen.any(|chosen| is_the_same(&chosen.record, record))
    });
    plan.same = others.map(|record| record.id.clone()).collect();
    plan.same
        .sort_by_key(|id| (id.session.to_string(), id.number));
    Ok(())
}

/// Whether both have the same text. A note is also in the line that wrote it.
fn is_the_same(one: &Record, other: &Record) -> bool {
    let text = |record: &Record| match &record.details {
        Details::Command(command) => Some(command.command.clone()),
        Details::Note(note) => Some(note.text.clone()),
        Details::Request(request) => request.text.clone(),
        _ => None,
    };
    let (Some(text), Some(other_text)) = (text(one), text(other)) else {
        return false;
    };
    let wrote = |line: &str, note: &str| line.starts_with("trops note ") && line.contains(note);
    text == other_text
        || match (&one.details, &other.details) {
            (Details::Command(_), Details::Note(_)) => wrote(&text, &other_text),
            (Details::Note(_), Details::Command(_)) => wrote(&other_text, &text),
            _ => false,
        }
}

/// Why a record is not among those of this host and user.
fn not_here(dir: &TropsDir, id: &RecordId) -> Result<String, DeletionError> {
    let logs = history::logs(dir)?;
    let mut others = logs.iter().filter(|log| *log.id() == id.session);
    let found = others.find(|log| log.records.iter().any(|record| record.id == *id));
    Ok(match found {
        Some(log) => format!(
            "{id} was recorded by {} on {}, and can only be deleted there",
            log.session.user, log.session.host
        ),
        None => format!("there is no record {id}"),
    })
}

/// Finds the records of these files.
fn choose_files(items: &[Item], logs: &[OwnLog], plan: &mut Plan) {
    if items.is_empty() {
        return;
    }
    plan.is_everything = true;
    let mut matcher = Matcher::new(items);
    let mut commands = Vec::new();
    for log in logs {
        let chosen = plan.lines.get(&log.session).cloned().unwrap_or_default();
        for record in session_log::parse(&log.text).records {
            match record.details {
                Details::Command(_) if chosen.contains_key(&record.id.number) => {}
                Details::Command(command) => commands.push(command.command),
                Details::File(file) if matcher.has(&file.path) => {
                    *plan.files.entry(file.path).or_default() += 1;
                    plan.records += 1;
                }
                Details::File(_) => plan.is_everything = false,
                _ => {}
            }
        }
        let is_wanted = |record: &Record| match &record.details {
            Details::File(file) => plan.files.contains_key(&file.path),
            _ => false,
        };
        let lines = session_log::lines_of(&log.text, is_wanted);
        if !lines.is_empty() {
            plan.lines
                .entry(log.session.clone())
                .or_default()
                .extend(lines);
        }
    }
    if plan.records == 0 {
        return;
    }
    let names = Names::new(items, plan.files.keys());
    plan.commands = commands.iter().filter(|line| names.are_in(line)).count();
    plan.changed.retain(|path| !plan.files.contains_key(path));
}

/// Whether a commit that was sent has one of the records or files.
fn is_sent(dir: &TropsDir, logs: &[OwnLog], plan: &Plan) -> Result<bool, DeletionError> {
    let repo = Repo::new(dir.repo());
    let mut deleted = Deleted::default();
    deleted.add(plan);
    let filter = deleted.filter(folders(logs), HashSet::new());
    for commit in repo.sent_anywhere()? {
        let sizes = repo.sizes(&commit)?;
        for log in logs {
            let first = plan.lines.get(&log.session);
            let first = first.and_then(|lines| lines.values().min());
            let size = sizes.get(&log.place).copied().unwrap_or(0);
            if first.is_some_and(|(start, _)| (*start as u64) < size) {
                return Ok(true);
            }
        }
        // A file or an output is sent before its record if a sync comes in
        // between.
        if repo.has_files_of(&commit, &filter)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn folders(logs: &[OwnLog]) -> Vec<String> {
    let folders: BTreeSet<String> = logs.iter().map(|log| log.root.folder()).collect();
    folders.into_iter().collect()
}

/// The names of the deleted files, as they can be in a command.
struct Names {
    /// Most names are one word of a command line.
    words: HashSet<String>,
    others: Vec<String>,
}

impl Names {
    fn new<'a>(items: &'a [Item], files: impl Iterator<Item = &'a String>) -> Self {
        let mut names = Self {
            words: HashSet::new(),
            others: Vec::new(),
        };
        let files = files.map(Path::new).filter_map(Path::file_name);
        let directories = items.iter().filter_map(|item| match item {
            Item::Directory(path) => path.file_name(),
            Item::File(_) => None,
        });
        let all: BTreeSet<String> = files
            .chain(directories)
            .map(|name| name.to_string_lossy().into_owned())
            .collect();
        for name in all {
            if name.chars().all(is_of_a_name) {
                names.words.insert(name);
            } else {
                names.others.push(name);
            }
        }
        names
    }

    fn are_in(&self, line: &str) -> bool {
        line.split(|letter| !is_of_a_name(letter))
            .any(|word| self.words.contains(word))
            || self.others.iter().any(|name| line.contains(name))
    }
}

fn is_of_a_name(letter: char) -> bool {
    letter.is_alphanumeric() || "._-+@%".contains(letter)
}

/// What `delete` has done.
#[derive(Debug)]
pub struct Done {
    pub plan: Plan,
    /// For each item, whether it was still recorded until now.
    pub is_new: Vec<bool>,
}

/// Does not record these files any more, and deletes the records of them and
/// those with these IDs. It can be stopped at any point and run again.
pub fn delete(dir: &TropsDir, items: &[Item], ids: &[RecordId]) -> Result<Done, DeletionError> {
    let _sync = sync::wait_for_others(dir).map_err(Box::new)?;
    let recording = no_recording(dir).map_err(io_error(&dir.recording_lock()))?;
    recorded_files::forget(dir).map_err(io_error(&dir.recorded_files()))?;
    let lock = git::lock(dir).map_err(io_error(&dir.repo_lock()))?;
    // What comes from an earlier time must not be deleted by a later one. After
    // that, it is not written down any more, but may be named again.
    let earlier = Deleted::load(dir)?.unwrap_or_default();
    finish_with_locks(dir, [&recording, &lock])?;
    // First, because nothing may change if a record cannot be deleted.
    let plan = plan_with(dir, items, ids, &earlier)?;
    let is_new = removed::set_with_lock(dir, items, true)?;
    if !plan.is_empty() {
        let mut deleted = Deleted::load(dir)?.unwrap_or_default();
        deleted.add(&plan);
        deleted.is_unfinished = true;
        deleted.save(dir)?;
        work(dir, deleted, [&recording, &lock])?;
    }
    Ok(Done { plan, is_new })
}

/// Whether trops was stopped while it deleted something.
pub fn is_unfinished(dir: &TropsDir) -> Result<bool, DeletionError> {
    Ok(Deleted::load(dir)?.is_some_and(|deleted| deleted.is_unfinished))
}

/// Finishes what was stopped. The caller holds the lock of the sync, but no
/// other one.
pub(crate) fn finish(dir: &TropsDir) -> Result<(), DeletionError> {
    if !is_unfinished(dir)? {
        return Ok(());
    }
    let recording = no_recording(dir).map_err(io_error(&dir.recording_lock()))?;
    recorded_files::forget(dir).map_err(io_error(&dir.recorded_files()))?;
    let lock = git::lock(dir).map_err(io_error(&dir.repo_lock()))?;
    finish_with_locks(dir, [&recording, &lock])
}

fn finish_with_locks(dir: &TropsDir, locks: [&File; 2]) -> Result<(), DeletionError> {
    match Deleted::load(dir)? {
        Some(deleted) if deleted.is_unfinished => work(dir, deleted, locks),
        _ => Ok(()),
    }
}

/// Every step can be done again. The caller holds all locks.
fn work(dir: &TropsDir, mut deleted: Deleted, locks: [&File; 2]) -> Result<(), DeletionError> {
    let mut logs = own_logs(dir)?;
    for log in &mut logs {
        let Some(lines) = deleted.lines.get(&log.session) else {
            continue;
        };
        if let Some(text) = session_log::without(&log.text, lines) {
            log.text = text;
            session_log::delete(&log.path, lines)?;
        }
    }

    let repo = Repo::new(dir.repo());
    rewrite(dir, &repo, &deleted, &logs)?;
    repo.tidy_up(&mentioned(dir, &logs)?, locks)?;

    if repo.is_shared() {
        deleted.is_unfinished = false;
        deleted.save(dir)
    } else {
        // All commits were rewritten.
        fs::remove_file(dir.deleted()).map_err(io_error(&dir.deleted()))
    }
}

fn rewrite(
    dir: &TropsDir,
    repo: &Repo,
    deleted: &Deleted,
    logs: &[OwnLog],
) -> Result<(), DeletionError> {
    let sent = repo.sent()?;
    let kept = repo.kept()?;
    let all = folders(logs);
    let used = used(logs);

    // Another machine uses these names in the shared repository.
    let is_taken = |folder: &String| {
        let start = format!("refs/trops/kept/{folder}/");
        kept.iter().any(|(name, _)| name.starts_with(&start))
    };
    let free: Vec<String> = all.iter().filter(|name| !is_taken(name)).cloned().collect();
    // What comes after the shared branch was made here, but without one, the
    // commits of the other machine are in the same history.
    let of_branch = if sent.is_empty() {
        free.clone()
    } else {
        all.clone()
    };
    let filter = deleted.filter(of_branch, used.clone());
    let head = repo.head()?;
    let new = repo.rewrite(&head, &sent, &filter, &free)?;
    // Without a commit, there would be no root. That cannot happen, because the
    // first commit is the one of `trops setup`.
    let new = new.unwrap_or_else(|| head.clone());
    repo.move_to(&new, &filter)?;

    let filter = deleted.filter(all, used);
    for (name, head) in &kept {
        let new = repo.rewrite(head, &sent, &filter, &[])?;
        repo.move_kept(name, new.as_deref())?;
    }
    // Logs that were copied by a sync, but not committed.
    for log in logs {
        let copy = dir.repo().join(&log.place);
        if let Some(lines) = deleted.lines.get(&log.session)
            && copy.exists()
        {
            session_log::delete(&copy, lines)?;
        }
    }
    Ok(())
}

/// The versions of files that the records still mention.
fn used(logs: &[OwnLog]) -> HashSet<(String, String)> {
    let mut used = HashSet::new();
    for log in logs {
        let folder = log.root.folder();
        for file in log.files() {
            let place = Path::new(&folder)
                .join("files")
                .join(place_below_files(Path::new(&file.path)));
            let place = place.to_string_lossy().into_owned();
            let states = [file.before, file.after].into_iter().flatten();
            used.extend(
                states
                    .filter_map(|state| state.blob)
                    .map(|blob| (place.clone(), blob)),
            );
        }
    }
    used
}

/// Everything that looks like the ID of some content, in the logs and in what
/// trops keeps for itself. It does not matter in which kind of record.
fn mentioned(dir: &TropsDir, logs: &[OwnLog]) -> Result<BTreeSet<String>, DeletionError> {
    let mut found = BTreeSet::new();
    for log in logs {
        ids_in(&log.text, &mut found);
    }
    let mut directories = vec![dir.live(), dir.path().join("state")];
    while let Some(directory) = directories.pop() {
        for entry in fs::read_dir(&directory).map_err(io_error(&directory))? {
            let path = entry.map_err(io_error(&directory))?.path();
            match fs::symlink_metadata(&path) {
                Ok(about) if about.is_dir() => directories.push(path),
                Ok(about) if about.is_file() => match fs::read(&path) {
                    Ok(text) => ids_in(&text, &mut found),
                    // Another program has just finished with it.
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(source) => return Err(DeletionError::Io { path, source }),
                },
                _ => {}
            }
        }
    }
    Ok(found)
}

fn ids_in(text: &[u8], found: &mut BTreeSet<String>) {
    for word in text.split(|byte| !byte.is_ascii_hexdigit()) {
        if word.len() == 40 {
            found.insert(String::from_utf8_lossy(word).into_owned());
        }
    }
}

/// Takes what was deleted out of the commits that are sent next. It can be there
/// if they were sent to another repository before, or if it was not known
/// whether they had arrived. The caller holds the lock of the sync only, and
/// calls `finish` when the old commits are not needed any more.
pub(crate) fn clean_unsent(dir: &TropsDir) -> Result<(), DeletionError> {
    let Some(mut deleted) = Deleted::load(dir)? else {
        return Ok(());
    };
    let repo = Repo::new(dir.repo());
    let sent = repo.sent()?;
    let folders = folders(&own_logs(dir)?);
    // Without the locks and the records, which are usually not needed.
    let filter = deleted.filter(folders.clone(), HashSet::new());
    if !repo.has_deleted(&repo.head()?, &sent, &filter)? {
        return Ok(());
    }
    let _recording = no_recording(dir).map_err(io_error(&dir.recording_lock()))?;
    let _lock = git::lock(dir).map_err(io_error(&dir.repo_lock()))?;
    let logs = own_logs(dir)?;
    let filter = deleted.filter(folders, used(&logs));
    if repo.has_deleted(&repo.head()?, &sent, &filter)? {
        deleted.is_unfinished = true;
        deleted.save(dir)?;
        rewrite(dir, &repo, &deleted, &logs)?;
    }
    Ok(())
}

/// What must not get into another branch. The caller makes sure that nothing is
/// recorded.
pub(crate) fn filter(dir: &TropsDir) -> Result<Option<Filter>, DeletionError> {
    let Some(deleted) = Deleted::load(dir)? else {
        return Ok(None);
    };
    let logs = own_logs(dir)?;
    Ok(Some(deleted.filter(folders(&logs), used(&logs))))
}

/// Whether the other hosts can still see something that was deleted here.
pub fn is_unsent(dir: &TropsDir) -> Result<bool, DeletionError> {
    Ok(dir.deleted().exists() && Repo::new(dir.repo()).has_unsent_commits()?)
}

fn io_error(path: &Path) -> impl FnOnce(io::Error) -> DeletionError {
    let path = path.to_owned();
    |source| DeletionError::Io { path, source }
}
