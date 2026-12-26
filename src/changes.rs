//! Finds out which files a command changed, by looking at the files that its
//! line names before it starts and after it ends.

use std::collections::{HashMap, HashSet};
use std::env;
use std::ffi::OsString;
use std::fs::{self, DirBuilder, OpenOptions};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::command_line::{Named, continues_a_job, may_name_files, named_files};
use crate::config::{Config, ConfigError, TropsDir};
use crate::files::{self, FileError, Found, FoundFile, Rules, Stat, Store};
use crate::git;
use crate::mask::mask;
use crate::no_content::{NoContent, NoContentError};
use crate::record::{Actor, Change, Details, FileChange, RecordId, SessionId, Skipped};
use crate::removed::{Removed, RemovedError};
use crate::secret_files::{InvalidPattern, SecretFiles};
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

    pub fn file(path: &Path) -> Self {
        let id = git::blob_id(path.as_os_str().as_bytes());
        Self(format!("file-{id}"))
    }
}

impl Changes<'_> {
    /// Keeps the files that the line names, as they are now.
    pub fn before(&self, line: &str, cwd: &Path) -> Result<(), ChangesError> {
        self.keep(self.named(line, cwd)?)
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
        let mut create = DirBuilder::new();
        create.recursive(true).mode(0o700);
        create.create(&place).map_err(io_error(&place))?;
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
    /// command. Fails with `NoBefore` if `before` was not called.
    pub fn after(
        &self,
        line: &str,
        cwd: &Path,
        exit: i32,
        actor: &Actor,
        command: &RecordId,
    ) -> Result<(), ChangesError> {
        if !may_name_files(line) {
            return Ok(());
        }
        // The line is read again, because the command may have made more of its
        // words into files, such as `f*`.
        let named = self.named(line, cwd)?;
        let is_stopped = exit == stopped_by_ctrl_z();
        self.record_changes(named, is_stopped, actor, Some(command))
    }

    /// Records what an AI changed in the file since `before_edit`. The record
    /// belongs to no command.
    pub fn after_edit(&self, path: &Path, actor: &Actor) -> Result<(), ChangesError> {
        self.record_changes(vec![one_file(path)], false, actor, None)
    }

    fn record_changes(
        &self,
        named: Vec<Named>,
        is_stopped: bool,
        actor: &Actor,
        command: Option<&RecordId>,
    ) -> Result<(), ChangesError> {
        let place = self.place();
        let path = place.join("found.json");
        let Some(before) = read_json::<Before>(&path)? else {
            return if named.is_empty() {
                Ok(())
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
        // Only now, because this command may be the one that removes a file.
        let removed = Removed::load(self.dir)?;
        candidates.retain(|file| !removed.contains(&file.path));
        candidates.retain(|file| match known.get(&file.path) {
            // Some files of the system always have the size 0.
            Some((_, Found::File(old))) => {
                old.stat.size == 0 || Stat::of(&file.path).as_ref() != Some(&old.stat)
            }
            _ => true,
        });

        let mut changes = Vec::new();
        for (Named { path, .. }, new) in self.look_at(candidates)? {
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
            if let Some(change) = compare(path, old, new, before.start) {
                changes.push(change);
            }
        }
        self.record(&changes, actor, command)?;
        self.clean_up()
    }

    fn record(
        &self,
        changes: &[Changed],
        actor: &Actor,
        command: Option<&RecordId>,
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
        let new = changes.iter().filter_map(|change| match &change.after {
            None => Some((change.path.as_path(), None)),
            Some(file) => Some((change.path.as_path(), Some(file.content.as_deref()?))),
        });
        store.save(&new.collect::<Vec<_>>())?;

        for change in changes {
            let state = |file: &Option<FoundFile>| file.as_ref().map(FoundFile::state_with_blob);
            let details = Details::File(FileChange {
                of: command.cloned(),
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
        let mut rules = None;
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
                if rules.is_none() {
                    rules = Some(rules_of(self.dir, self.home.as_deref())?);
                }
                let rules = rules.as_ref().expect("it was just set");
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
        if !closed.is_empty() {
            let paths: Vec<&Path> = closed.iter().map(|(file, _)| file.path.as_path()).collect();
            // It fails when `sudo` would ask for a password. Then the files
            // are recorded without their content.
            if let Ok(found) = look_as_root(self.dir, self.home.as_deref(), &paths) {
                for (entry, found) in closed.iter_mut().zip(found) {
                    entry.1 = found;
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

    /// Remembers where the command starts. Called after `before`.
    pub fn keep_cwd(&self, cwd: &Path) -> Result<(), ChangesError> {
        let place = self.place();
        let mut create = DirBuilder::new();
        create.recursive(true).mode(0o700);
        create.create(&place).map_err(io_error(&place))?;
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

    pub fn clean_up(&self) -> Result<(), ChangesError> {
        let place = self.place();
        match fs::remove_dir_all(&place) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(io_error(&place)(error)),
            _ => Ok(()),
        }
    }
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
    let hash = |file: &FoundFile| {
        let content = file.content.as_deref();
        file.hash.clone().or_else(|| content.map(git::blob_id))
    };
    let is_new = is_changed_since(&after, start, |stat| stat.modified);
    let (change, before, after) = match (before, after) {
        (Found::Missing, Found::File(after)) => (Change::Created, None, Some(*after)),
        (Found::File(before), Found::Missing) => (Change::Deleted, Some(*before), None),
        (Found::File(before), Found::File(after)) => {
            let same_content = match (&before.content, &after.content) {
                (Some(before), Some(after)) => before == after,
                _ => match (hash(&before), hash(&after)) {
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

pub fn rules_of(dir: &TropsDir, home: Option<&Path>) -> Result<Rules, ChangesError> {
    Ok(Rules {
        no_content: NoContent::load(dir)?,
        ..rules_for_one(dir, home)?
    })
}

/// For a file that the user asks for. Only secrets are left out then.
pub fn rules_for_one(dir: &TropsDir, home: Option<&Path>) -> Result<Rules, ChangesError> {
    let config = Config::read(&dir.config())?;
    let home = home.unwrap_or(Path::new("/"));
    Ok(Rules {
        secret_files: SecretFiles::new(home, dir.path(), &config.secret_files)?,
        no_content: NoContent::default(),
    })
}

/// Starts trops again as root, to read these files. Never asks for a password.
fn look_as_root(dir: &TropsDir, home: Option<&Path>, paths: &[&Path]) -> io::Result<Vec<Found>> {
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
    let mut list = Vec::new();
    for path in paths {
        list.extend_from_slice(path.as_os_str().as_bytes());
        list.push(0);
    }
    let _ = child.stdin.take().expect("it is a pipe").write_all(&list);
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
/// content.
pub fn answer_look(
    dir: &TropsDir,
    home: Option<&Path>,
    mut paths: impl Read,
    mut to: impl Write,
) -> Result<(), ChangesError> {
    let rules = rules_of(dir, home)?;
    let mut list = Vec::new();
    paths
        .read_to_end(&mut list)
        .map_err(io_error(Path::new("input")))?;
    for path in list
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
