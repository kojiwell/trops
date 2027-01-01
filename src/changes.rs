//! Finds out which files a command changed, by looking at the files that its
//! line names before it starts and after it ends.

mod during;
mod meanwhile;

use std::collections::{HashMap, HashSet};
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, DirBuilder, OpenOptions};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::binary_files::{self, BinaryFiles};
use crate::command_line::{
    Named, continues_a_job, may_change_more, may_name_files, named_files, quoted,
};
use crate::config::{Config, ConfigError, TropsDir};
use crate::deletion;
use crate::files::{self, FileError, Found, FoundFile, Rules, Stat, Store};
use crate::git;
use crate::mask::mask;
use crate::network_disk;
use crate::no_content::{NoContent, NoContentError};
use crate::not_recorded;
use crate::record::{Actor, Change, Details, FileChange, HowFound, RecordId, SessionId, Skipped};
use crate::recorded_files::RecordedFilesError;
use crate::removed::{Removed, RemovedError};
use crate::secret_files::{self, InvalidPattern, SecretFiles};
use crate::session::{self, SessionError};

/// How much is copied before one command. The files after that are compared
/// without their content.
const BUDGET: usize = 20_000_000;

const KEPT_FOR: Duration = Duration::from_secs(24 * 60 * 60);

/// The clock for files can be a little behind the other one.
const CLOCK_DIFFERENCE: Duration = Duration::from_millis(20);

#[derive(Debug, thiserror::Error)]
pub enum ChangesError {
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("the files were not looked at before the command")]
    NoBefore,
    #[error("cannot understand {}: {source}", path.display())]
    Broken {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    RecordedFiles(#[from] RecordedFilesError),
    #[error(transparent)]
    Removed(#[from] RemovedError),
    #[error(transparent)]
    NoContent(#[from] NoContentError),
    #[error(transparent)]
    Pattern(#[from] InvalidPattern),
    #[error(transparent)]
    File(#[from] FileError),
    #[error(transparent)]
    Session(#[from] SessionError),
}

/// What was there before a command. The content of each file is kept next to
/// it, in a file that is named after its place in the list.
#[derive(Debug, Serialize, Deserialize)]
struct Before {
    /// Since 1970.
    start: Duration,
    files: Vec<BeforeFile>,
    /// Paths where nothing was. Only their hash is written down, because any
    /// word of a line can be here, and it may be a password.
    missing: HashSet<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
struct BeforeFile {
    path: PathBuf,
    sudo: bool,
    found: Found,
}

/// A command that is about to start, or that has just ended.
pub struct Changes<'a> {
    pub dir: &'a TropsDir,
    pub session: &'a SessionId,
    pub home: Option<PathBuf>,
    pub key: Key,
}

/// Why something is missing in the records, although the command ran as root.
#[derive(Debug, thiserror::Error)]
#[error(
    "root cannot run {}, so the content of files that only root can read is not recorded. \
     Install trops on the disk of this host, for example in /usr/local/bin",
    program.display()
)]
pub struct RootCannotRun {
    program: PathBuf,
}

/// What the user should know after a command.
#[derive(Debug, Default)]
pub struct Told {
    pub root_cannot_run: Option<RootCannotRun>,
    /// Files that are not looked at any more, because they change all the time.
    busy: Vec<PathBuf>,
}

impl Told {
    pub fn about_busy_files(&self) -> Option<String> {
        let names: Vec<String> = self.busy.iter().map(|path| quoted_path(path)).collect();
        let (first, more) = names.split_first()?;
        let (subject, them) = match more.len() {
            0 => (format!("{first} seems"), "it"),
            1 => (format!("{first} and one more file seem"), "them"),
            more => (format!("{first} and {more} more files seem"), "them"),
        };
        Some(format!(
            "{subject} to change all the time, so trops only looks at {them} if a command names {them}. To look again: trops add {}",
            names.join(" ")
        ))
    }
}

/// For the command line, also if the name has a space.
pub fn quoted_path(path: &Path) -> String {
    quoted(&[path.to_string_lossy().into_owned()])
}

/// Tells apart what is going on at the same time in one session. A person does
/// one thing after another in a shell, but an AI may do several at once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key(String);

impl Key {
    pub fn shell() -> Self {
        Self("shell".to_owned())
    }

    /// For a command, which is the same before and after it runs.
    pub fn command(line: &str, cwd: &Path) -> Self {
        let id = git::blob_id(format!("{}\0{line}", cwd.display()).as_bytes());
        Self(format!("command-{id}"))
    }

    /// For one use of a tool, if the AI tool gives it an ID.
    pub fn call(id: &str) -> Self {
        Self(format!("call-{}", git::blob_id(id.as_bytes())))
    }

    /// For a command that `trops capture` records itself.
    pub fn capture() -> Self {
        Self(format!("capture-{}", std::process::id()))
    }

    /// Whether this is the name of a place for a command of an AI tool.
    pub fn is_of_a_tool(name: &OsStr) -> bool {
        let name = name.to_string_lossy();
        name.starts_with("command-") || name.starts_with("call-")
    }

    pub fn file(path: &Path) -> Self {
        let id = git::blob_id(path.as_os_str().as_bytes());
        Self(format!("file-{id}"))
    }
}

impl Changes<'_> {
    /// Keeps the files that the line names, as they are now, and notes how the
    /// other recorded files are.
    pub fn before(&self, line: &str, cwd: &Path) -> Result<(), ChangesError> {
        let named = self.named(line, cwd)?;
        let paths = named.iter().map(|file| file.path.clone()).collect();
        let result = self.keep(named);
        if may_change_more(line) {
            // A problem with files that the line does not name stops nothing.
            let _ = self.note_recorded(&paths);
        }
        result
    }

    /// If a running command of this session names the file. What happens to it
    /// is then recorded with that command.
    pub fn is_named_by_a_command(&self, path: &Path) -> Result<bool, ChangesError> {
        let all = self.dir.before(self.session);
        let entries = match fs::read_dir(&all) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            entries => entries.map_err(io_error(&all))?,
        };
        for entry in entries.flatten() {
            // Edits have a place of their own there, too.
            if entry.file_name().to_string_lossy().starts_with("file-") {
                continue;
            }
            let found = read_json::<Before>(&entry.path().join("found.json"))?;
            if found.is_some_and(|before| {
                before.missing.contains(&hash(path))
                    || before.files.iter().any(|file| file.path == path)
            }) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Keeps one file as it is now, before an AI edits it.
    pub fn before_edit(&self, path: &Path) -> Result<(), ChangesError> {
        self.keep(vec![one_file(path)])
    }

    fn keep(&self, named: Vec<Named>) -> Result<(), ChangesError> {
        let place = self.place();
        self.clean_up()?;
        self.remove_old()?;
        if named.is_empty() {
            return Ok(());
        }

        let start = now();
        let mut before = Before {
            start,
            files: Vec::new(),
            missing: HashSet::new(),
        };
        create_place(&place)?;
        let mut budget = BUDGET;
        for (Named { path, sudo }, mut found) in self.look_at(named)? {
            match &mut found {
                Found::Missing => {
                    before.missing.insert(hash(&path));
                    continue;
                }
                Found::NotAFile => continue,
                Found::Unknown => {}
                Found::File(file) => {
                    if let Some(content) = &file.content {
                        if content.len() <= budget {
                            budget -= content.len();
                            write(&place.join(before.files.len().to_string()), content)?;
                        } else {
                            file.skipped = Some(Skipped::TooLarge);
                        }
                    }
                }
            }
            before.files.push(BeforeFile { path, sudo, found });
        }
        write_json(&place.join("found.json"), &before)
    }

    /// Records what changed since `before`. `command` is the record of the
    /// command. Fails with `NoBefore` if `before` was not called. Returns what
    /// the user can do something about, such as content that is missing although
    /// `sudo` should have given it.
    pub fn after(
        &self,
        line: &str,
        cwd: &Path,
        exit: i32,
        actor: &Actor,
        command: &RecordId,
    ) -> Result<Told, ChangesError> {
        // Before the note goes away with everything else.
        let note = self.note().ok().flatten();
        // The line is read again, because the command may have made more of its
        // words into files, such as `f*`.
        let named = match may_name_files(line) {
            true => self.named(line, cwd)?,
            false => Vec::new(),
        };
        let paths = named.iter().map(|file| file.path.clone()).collect();
        let is_stopped = exit == stopped_by_ctrl_z();
        let result = self.record_changes(named, is_stopped, actor, Some(command), None);
        let mut told = Told::default();
        if let Some(note) = note {
            told.busy = self
                .record_during(note, &paths, actor, command)
                .unwrap_or_default();
            let _ = self.clean_up();
        }
        told.root_cannot_run = result?;
        Ok(told)
    }

    /// Records what an AI changed in the file since `before_edit`. The record
    /// belongs to no command, so it says itself where the AI worked.
    pub fn after_edit(
        &self,
        path: &Path,
        cwd: Option<&Path>,
        actor: &Actor,
    ) -> Result<(), ChangesError> {
        self.record_changes(vec![one_file(path)], false, actor, None, cwd)?;
        Ok(())
    }

    fn record_changes(
        &self,
        named: Vec<Named>,
        is_stopped: bool,
        actor: &Actor,
        command: Option<&RecordId>,
        cwd: Option<&Path>,
    ) -> Result<Option<RootCannotRun>, ChangesError> {
        let place = self.place();
        let path = place.join("found.json");
        let Some(before) = read_json::<Before>(&path)? else {
            return if named.is_empty() {
                Ok(None)
            } else {
                Err(ChangesError::NoBefore)
            };
        };

        let mut known = HashMap::new();
        let mut candidates = Vec::new();
        for (index, file) in before.files.into_iter().enumerate() {
            candidates.push(Named {
                path: file.path.clone(),
                sudo: file.sudo,
            });
            known.insert(file.path, (index, file.found));
        }
        candidates.extend(
            named
                .into_iter()
                .filter(|file| !known.contains_key(&file.path)),
        );
        if is_stopped {
            self.remember_for_later(&candidates)?;
        }
        // From here on, nothing is deleted until the changes are recorded.
        let lock = self.dir.recording_lock();
        let _recording = deletion::recording(self.dir).map_err(io_error(&lock))?;
        // Only now, because this command may be the one that removes a file.
        let removed = Removed::load(self.dir)?;
        // `trops show` tells about the ones that a command changes.
        candidates.retain(|file| command.is_some() || !removed.contains(&file.path));
        candidates.retain(|file| match known.get(&file.path) {
            // Some files of the system always have the size 0.
            Some((_, Found::File(old))) => {
                old.stat.size == 0 || Stat::of(&file.path).as_ref() != Some(&old.stat)
            }
            _ => true,
        });

        let mut changes = Vec::new();
        let mut left_out = Vec::new();
        let mut is_closed_to_root = false;
        for (Named { path, sudo }, new) in self.look_at(candidates)? {
            let old = match known.remove(&path) {
                Some((index, Found::File(mut old))) => {
                    if old.skipped.is_none() {
                        let copy = place.join(index.to_string());
                        old.content = Some(fs::read(&copy).map_err(io_error(&copy))?);
                    }
                    Found::File(old)
                }
                Some((_, found)) => found,
                None if before.missing.contains(&hash(&path)) => Found::Missing,
                // It may have been there without being named by the line.
                None if is_changed_since(&new, before.start, |stat| stat.changed) => Found::Missing,
                None => continue,
            };
            let is_unknown = new == Found::Unknown;
            let is_unreadable = matches!(
                &new,
                Found::File(file) if file.skipped == Some(Skipped::Unreadable)
            );
            let is_removed = removed.contains(&path);
            let change = compare(path, old, new, before.start);
            if is_removed {
                left_out.extend(change.map(|change| change.path));
                continue;
            }
            // Nobody can tell whether an unknown file changed.
            is_closed_to_root |= sudo && (is_unknown || (is_unreadable && change.is_some()));
            if let Some(change) = change {
                changes.push(change);
            }
        }
        self.record(&changes, actor, command, cwd, None)?;
        if let Some(command) = command {
            let place = self.dir.not_recorded(self.session);
            not_recorded::remember(self.dir, command, &left_out).map_err(io_error(&place))?;
        }
        self.clean_up()?;
        Ok(is_closed_to_root.then(root_cannot_run_trops).flatten())
    }

    fn record(
        &self,
        changes: &[Changed],
        actor: &Actor,
        command: Option<&RecordId>,
        cwd: Option<&Path>,
        found: Option<&HowFound>,
    ) -> Result<(), ChangesError> {
        if changes.is_empty() {
            return Ok(());
        }
        let root = session::root(self.dir, self.session)?;
        let store = Store::new(self.dir, &root);
        // The version before the command is committed too. Otherwise other
        // hosts could not show the difference.
        let old = changes.iter().filter_map(|change| {
            let content = change.before.as_ref()?.content.as_deref()?;
            Some((change.path.as_path(), Some(content)))
        });
        store.save(&old.collect::<Vec<_>>())?;
        // Only the work itself gets the tags. The version before it can be from
        // anyone.
        let store = store.with_tags_of(self.session);
        let new = changes.iter().filter_map(|change| match &change.after {
            None => Some((change.path.as_path(), None)),
            Some(file) => Some((change.path.as_path(), Some(file.content.as_deref()?))),
        });
        store.save(&new.collect::<Vec<_>>())?;

        for change in changes {
            let state = |file: &Option<FoundFile>| file.as_ref().map(FoundFile::state_with_blob);
            let details = Details::File(FileChange {
                of: command.cloned(),
                found: found.cloned(),
                cwd: cwd.map(|cwd| cwd.to_string_lossy().into_owned()),
                path: change.path.to_string_lossy().into_owned(),
                change: change.change,
                skipped: change.skipped.clone(),
                before: state(&change.before),
                after: state(&change.after),
            });
            session::append(self.dir, self.session.clone(), actor.clone(), details)?;
        }
        Ok(())
    }

    fn named(&self, line: &str, cwd: &Path) -> Result<Vec<Named>, ChangesError> {
        let variable = |name: &str| match name {
            "PWD" => cwd.to_str().map(str::to_owned),
            _ => env::var(name).ok(),
        };
        let mut named = if continues_a_job(line) {
            read_json(&self.dir.suspended(self.session))?.unwrap_or_default()
        } else {
            named_files(line, cwd, self.home.as_deref(), &variable)
        };
        for file in &mut named {
            if let Ok(path) = files::full_path(&file.path) {
                file.path = path;
            }
        }
        let mut seen = HashSet::new();
        named.retain(|file| !is_of_the_system(&file.path) && seen.insert(file.path.clone()));
        Ok(named)
    }

    /// Reads the files as this user. With `sudo` on the line, the files that
    /// this user cannot read are then read as root.
    fn look_at(&self, named: Vec<Named>) -> Result<Vec<(Named, Found)>, ChangesError> {
        let mut known = None;
        let mut result = Vec::new();
        for file in named {
            // Most words are not files, and then the settings are not needed.
            let is_missing = matches!(
                fs::metadata(&file.path),
                Err(error) if error.kind() == io::ErrorKind::NotFound
            );
            let found = if is_missing {
                Found::Missing
            } else {
                if known.is_none() {
                    let settings = RuleSettings::read(self.dir)?;
                    let rules = settings.rules(self.dir, self.home.as_deref())?;
                    known = Some((settings, rules));
                }
                let (_, rules) = known.as_ref().expect("it was just set");
                // A word can be anything, such as a text that is too long for
                // a file name.
                files::look(&file.path, rules).unwrap_or(Found::Unknown)
            };
            result.push((file, found));
        }

        let only_root = |(file, found): &&mut (Named, Found)| {
            let is_closed = match found {
                Found::Unknown => true,
                Found::File(found) => found.skipped == Some(Skipped::Unreadable),
                _ => false,
            };
            file.sudo && is_closed
        };
        let mut closed: Vec<_> = result.iter_mut().filter(only_root).collect();
        if let Some((settings, _)) = &known
            && !closed.is_empty()
        {
            let paths: Vec<&Path> = closed.iter().map(|(file, _)| file.path.as_path()).collect();
            // It fails when `sudo` would ask for a password. Then the files
            // are recorded without their content.
            if let Ok(found) = look_as_root(self.dir, self.home.as_deref(), settings, &paths) {
                for (entry, found) in closed.iter_mut().zip(found) {
                    // On NFS, root can know less than this user.
                    if found != Found::Unknown {
                        entry.1 = found;
                    }
                }
            }
        }
        Ok(result)
    }

    /// An editor that was stopped with Ctrl-Z goes on with `fg`, and that line
    /// does not name its files.
    fn remember_for_later(&self, files: &[Named]) -> Result<(), ChangesError> {
        let path = self.dir.suspended(self.session);
        let mut list: Vec<Named> = read_json(&path)?.unwrap_or_default();
        for file in files {
            let has_secret = mask(&file.path.to_string_lossy()).count > 0;
            if !has_secret && !list.contains(file) {
                list.push(file.clone());
            }
        }
        let parent = path.parent().expect("it is in the trops directory");
        fs::create_dir_all(parent).map_err(io_error(parent))?;
        write_json(&path, &list)
    }

    fn place(&self) -> PathBuf {
        self.dir.before(self.session).join(&self.key.0)
    }

    /// An AI tool may not say that a command or an edit was cancelled. What
    /// was kept for it must not stay forever.
    fn remove_old(&self) -> Result<(), ChangesError> {
        let all = self.dir.before(self.session);
        let entries = match fs::read_dir(&all) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            entries => entries.map_err(io_error(&all))?,
        };
        for entry in entries.flatten() {
            let age = entry.metadata().and_then(|found| found.modified());
            let age = age.ok().and_then(|time| time.elapsed().ok());
            if age.is_some_and(|age| age > KEPT_FOR) {
                // Another hook may be doing the same.
                let _ = fs::remove_dir_all(entry.path());
            }
        }
        Ok(())
    }

    /// Remembers where the command or the edit starts. Called after `before`.
    pub fn keep_cwd(&self, cwd: &Path) -> Result<(), ChangesError> {
        let place = self.place();
        create_place(&place)?;
        write(&place.join("cwd"), cwd.as_os_str().as_bytes())
    }

    pub fn cwd(&self) -> Result<Option<PathBuf>, ChangesError> {
        let path = self.place().join("cwd");
        match fs::read(&path) {
            Ok(cwd) => Ok(Some(OsString::from_vec(cwd).into())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(io_error(&path)(error)),
        }
    }

    /// When the hook before this command was called, since 1970.
    pub fn called_at(&self) -> Option<Duration> {
        let about = fs::metadata(self.place().join("cwd")).ok()?;
        about.modified().ok()?.duration_since(UNIX_EPOCH).ok()
    }

    pub fn clean_up(&self) -> Result<(), ChangesError> {
        let place = self.place();
        match fs::remove_dir_all(&place) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(io_error(&place)(error)),
            _ => Ok(()),
        }
    }
}

fn create_place(place: &Path) -> Result<(), ChangesError> {
    let mut create = DirBuilder::new();
    create.recursive(true).mode(0o700);
    create.create(place).map_err(io_error(place))
}

fn one_file(path: &Path) -> Named {
    let path = files::full_path(path).unwrap_or_else(|_| path.to_owned());
    Named { path, sudo: false }
}

struct Changed {
    path: PathBuf,
    change: Change,
    skipped: Option<Skipped>,
    before: Option<FoundFile>,
    after: Option<FoundFile>,
}

fn compare(path: PathBuf, before: Found, after: Found, start: Duration) -> Option<Changed> {
    let is_new = is_changed_since(&after, start, |stat| stat.modified);
    let (change, before, after) = match (before, after) {
        (Found::Missing, Found::File(after)) => (Change::Created, None, Some(*after)),
        (Found::File(before), Found::Missing) => (Change::Deleted, Some(*before), None),
        (Found::File(before), Found::File(after)) => {
            let same_content = match (&before.content, &after.content) {
                (Some(before), Some(after)) => before == after,
                _ => match (before.content_id(), after.content_id()) {
                    (Some(before), Some(after)) => before == after,
                    _ => {
                        before.stat.size == after.stat.size
                            && before.stat.modified == after.stat.modified
                    }
                },
            };
            if same_content && before.state == after.state {
                return None;
            }
            (Change::Modified, Some(*before), Some(*after))
        }
        // It could not be read before, for example because `sudo` had not asked
        // for the password yet.
        (Found::Unknown, Found::File(after)) if is_new => (Change::Modified, None, Some(*after)),
        _ => return None,
    };
    let (mut before, mut after) = (before, after);
    let files = || [&before, &after].into_iter().flatten();
    let skipped = files().find_map(|file| file.skipped.clone());
    // The list can change while the command runs.
    if files().any(|file| file.skipped == Some(Skipped::NoContent)) {
        for file in [&mut before, &mut after].into_iter().flatten() {
            file.content = None;
        }
    }
    let is_unknown = change == Change::Modified && before.is_none();
    Some(Changed {
        path,
        change,
        skipped: skipped.or(is_unknown.then_some(Skipped::Unreadable)),
        before,
        after,
    })
}

fn is_changed_since(found: &Found, start: Duration, time: fn(&Stat) -> (i64, i64)) -> bool {
    let Found::File(file) = found else {
        return false;
    };
    let (seconds, nanoseconds) = time(&file.stat);
    let time = Duration::new(
        seconds.try_into().unwrap_or(0),
        nanoseconds.try_into().unwrap_or(0),
    );
    time + CLOCK_DIFFERENCE >= start
}

/// These are not files on a disk, and some change all the time. The settings
/// in `/proc/sys` are an exception.
fn is_of_the_system(path: &Path) -> bool {
    ["/dev", "/proc", "/sys"]
        .iter()
        .any(|place| path.starts_with(place))
        && !path.starts_with("/proc/sys")
}

/// The exit code that a shell shows after Ctrl-Z.
fn stopped_by_ctrl_z() -> i32 {
    let signal = if cfg!(target_os = "linux") { 20 } else { 18 };
    128 + signal
}

/// What the user has set about content that is not recorded. This user reads it
/// and passes it on to root, who may not be able to read the trops directory.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RuleSettings {
    secret_files: secret_files::Settings,
    no_content: NoContent,
    binary_files: binary_files::Settings,
}

impl RuleSettings {
    fn read(dir: &TropsDir) -> Result<Self, ChangesError> {
        let config = Config::read(&dir.config())?;
        Ok(Self {
            secret_files: config.secret_files,
            no_content: NoContent::load(dir)?,
            binary_files: config.binary_files,
        })
    }

    /// Does not read anything in the trops directory.
    fn rules(&self, dir: &TropsDir, home: Option<&Path>) -> Result<Rules, ChangesError> {
        let home = home.unwrap_or(Path::new("/"));
        Ok(Rules {
            secret_files: SecretFiles::new(home, dir.path(), &self.secret_files)?,
            no_content: self.no_content.clone(),
            binary_files: BinaryFiles::new(home, &self.binary_files)?,
        })
    }
}

pub fn rules_of(dir: &TropsDir, home: Option<&Path>) -> Result<Rules, ChangesError> {
    RuleSettings::read(dir)?.rules(dir, home)
}

/// For a file that the user asks for. Only secrets are left out then.
pub fn rules_for_one(dir: &TropsDir, home: Option<&Path>) -> Result<Rules, ChangesError> {
    let settings = RuleSettings {
        secret_files: Config::read(&dir.config())?.secret_files,
        no_content: NoContent::default(),
        binary_files: binary_files::Settings {
            without_content: false,
            ..Default::default()
        },
    };
    settings.rules(dir, home)
}

/// Starts trops again as root, to read these files. Never asks for a password.
/// The input is a line with the settings, and then the paths.
fn look_as_root(
    dir: &TropsDir,
    home: Option<&Path>,
    settings: &RuleSettings,
    paths: &[&Path],
) -> io::Result<Vec<Found>> {
    let mut input = serde_json::to_vec(settings)?;
    input.push(b'\n');
    for path in paths {
        input.extend_from_slice(path.as_os_str().as_bytes());
        input.push(0);
    }
    let mut command = Command::new("sudo");
    command.args(["-n", "--"]).arg(env::current_exe()?);
    command.arg("look").arg("--trops-dir").arg(dir.path());
    if let Some(home) = home {
        command.arg("--home").arg(home);
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let _ = child.stdin.take().expect("it is a pipe").write_all(&input);
    let output = child.wait_with_output()?;
    if !output.status.success() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }

    let mut rest = output.stdout.as_slice();
    let mut result = Vec::new();
    for _ in paths {
        let end = rest.iter().position(|byte| *byte == b'\n');
        let (line, after) = rest.split_at(end.ok_or(io::ErrorKind::UnexpectedEof)?);
        rest = &after[1..];
        let (length, mut found): (usize, Found) = serde_json::from_slice(line)?;
        let content = rest
            .split_off(..length)
            .ok_or(io::ErrorKind::UnexpectedEof)?;
        if let Found::File(file) = &mut found
            && file.skipped.is_none()
        {
            file.content = Some(content.to_owned());
        }
        result.push(found);
    }
    Ok(result)
}

/// The other side of `look_as_root`: a line for each path, followed by the
/// content. Without settings that it understands, it reads no file.
pub fn answer_look(
    dir: &TropsDir,
    home: Option<&Path>,
    mut from: impl Read,
    mut to: impl Write,
) -> Result<(), ChangesError> {
    let mut input = Vec::new();
    from.read_to_end(&mut input)
        .map_err(io_error(Path::new("input")))?;
    let end = input.iter().position(|byte| *byte == b'\n');
    let (settings, paths) = input.split_at(end.unwrap_or(input.len()));
    let mut settings: RuleSettings =
        serde_json::from_slice(settings).map_err(|source| ChangesError::Broken {
            path: "input".into(),
            source,
        })?;
    settings.no_content = settings.no_content.with_real_places();
    let rules = settings.rules(dir, home)?;
    for path in paths
        .strip_prefix(b"\n")
        .unwrap_or_default()
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
    {
        let path = PathBuf::from(OsString::from_vec(path.to_owned()));
        let found = files::look(&path, &rules).unwrap_or(Found::Unknown);
        let content = match &found {
            Found::File(file) => file.content.as_deref().unwrap_or_default(),
            _ => &[],
        };
        let line = serde_json::to_string(&(content.len(), &found)).expect("it has no odd keys");
        writeln!(to, "{line}")
            .and_then(|()| to.write_all(content))
            .map_err(io_error(Path::new("output")))?;
    }
    Ok(())
}

/// Asks `sudo` for something else, because it may only have wanted a password.
fn root_cannot_run_trops() -> Option<RootCannotRun> {
    let program = env::current_exe().ok()?;
    if !is_closed_to_root(&program, network_disk::has) {
        return None;
    }
    let mut command = Command::new("sudo");
    command.args(["-n", "--", "true"]);
    command.stdin(Stdio::null()).stdout(Stdio::null());
    let status = command.stderr(Stdio::null()).status().ok()?;
    status.success().then_some(RootCannotRun { program })
}

/// On a disk of another host, root usually has only the rights that everyone
/// has. All directories above the program must let everyone through, too.
fn is_closed_to_root(program: &Path, is_on_network: impl Fn(&Path) -> bool) -> bool {
    program.ancestors().any(|path| {
        let is_open = fs::metadata(path).is_ok_and(|found| found.mode() & 0o001 != 0);
        !is_open && is_on_network(path)
    })
}

fn now() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

fn hash(path: &Path) -> u64 {
    let mut hasher = DefaultHasher::new();
    path.hash(&mut hasher);
    hasher.finish()
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>, ChangesError> {
    match fs::read(path) {
        Ok(json) => {
            serde_json::from_slice(&json)
                .map(Some)
                .map_err(|source| ChangesError::Broken {
                    path: path.to_owned(),
                    source,
                })
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(io_error(path)(source)),
    }
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<(), ChangesError> {
    write(
        path,
        &serde_json::to_vec(value).expect("all paths are text"),
    )
}

fn write(path: &Path, content: &[u8]) -> Result<(), ChangesError> {
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .and_then(|mut file| file.write_all(content))
        .map_err(io_error(path))
}

fn io_error(path: &Path) -> impl FnOnce(io::Error) -> ChangesError {
    let path = path.to_owned();
    |source| ChangesError::Io { path, source }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn trops_dir(path: &Path) -> TropsDir {
        TropsDir::from_env(Some(path.into()), None).unwrap()
    }

    #[test]
    fn root_needs_the_settings_but_not_the_trops_directory() {
        let place = tempfile::tempdir().unwrap();
        let place = place.path().canonicalize().unwrap();
        let dir = trops_dir(&place.join("closed/to/root"));
        fs::create_dir_all(place.join("real/quiet")).unwrap();
        std::os::unix::fs::symlink(place.join("real"), place.join("link")).unwrap();
        let names = [
            "plain",
            "my.secret",
            "id.key",
            "real/quiet/f",
            "db",
            "real/f",
        ];
        for name in names {
            fs::write(place.join(name), name).unwrap();
        }
        fs::write(place.join("db"), "a page\0").unwrap();
        let paths = names.map(|name| place.join(name).to_str().unwrap().to_owned() + "\0");
        let ask = |settings: &str| {
            let input = settings.to_owned() + &paths.concat();
            let mut output = Vec::new();
            let result = answer_look(&dir, None, input.as_bytes(), &mut output);
            (result.is_ok(), String::from_utf8(output).unwrap())
        };

        let settings = serde_json::json!({
            "secret_files": {"add": ["*.secret"], "allow": []},
            "no_content": {"listed": [], "places": [place.join("link/quiet")]},
            "binary_files": {"without_content": true, "allow": []},
        });
        let (is_ok, output) = ask(&format!("{settings}\n"));
        assert!(is_ok);
        assert_eq!(output.matches(r#""skipped":"secret""#).count(), 2);
        assert_eq!(output.matches(r#""skipped":"no-content""#).count(), 1);
        assert_eq!(output.matches(r#""skipped":"binary""#).count(), 1);
        assert!(!output.contains("a page"));
        assert_eq!(output.matches(r#""skipped":null"#).count(), 2);
        assert!(output.contains("\nplain[") && output.ends_with("\nreal/f"));

        // Nothing is read without all of the settings.
        for broken in [
            "",
            "\n",
            "{}\n",
            "{\"secret_files\":{}}\n",
            &settings.to_string(),
        ] {
            assert_eq!(ask(broken), (false, String::new()), "{broken:?}");
        }
    }

    #[test]
    fn root_needs_the_rights_of_everyone_on_the_network() {
        let place = tempfile::tempdir().unwrap();
        let place = place.path().canonicalize().unwrap();
        let set = |path: &Path, mode| {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        };
        let home = place.join("home");
        let program = home.join("bin/trops");
        fs::create_dir_all(home.join("bin")).unwrap();
        fs::write(&program, "").unwrap();
        set(&home.join("bin"), 0o755);
        let is_on_network = |path: &Path| path.starts_with(&home);
        for (home_mode, program_mode, is_closed) in [
            (0o755, 0o755, false),
            (0o711, 0o755, false),
            (0o700, 0o755, true),
            (0o750, 0o755, true),
            (0o755, 0o700, true),
        ] {
            set(&home, home_mode);
            set(&program, program_mode);
            let result = is_closed_to_root(&program, is_on_network);
            assert_eq!(result, is_closed, "{home_mode:o} {program_mode:o}");
            // On a disk of this host, root can do everything.
            assert!(!is_closed_to_root(&program, |_| false));
        }
    }
}
