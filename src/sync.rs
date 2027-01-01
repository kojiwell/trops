//! Exchanges records with the other hosts through a shared Git repository.
//!
//! Recording goes on during a sync. The repository is only locked for the short
//! steps on this host, never while waiting for the network.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::AsFd;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use jiff::Timestamp;
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::sys::signal::{Signal, killpg};
use serde::{Deserialize, Serialize};

use crate::config::{Config, ConfigError, TropsDir};
use crate::deletion::{self, DeletionError};
use crate::files::{self, FileError};
use crate::git::{self, GitError, Repo};
use crate::permission::{self, PermissionError, Target, Unsent};
use crate::record::RecordId;
use crate::root::Root;
use crate::session;
use crate::session_log::{self, LogError};

/// How often to try again when other hosts keep pushing first.
const TRIES: u32 = 30;
/// How often to try again when the push fails although nobody else pushed.
const FAILURES: u32 = 3;
/// How long `trops log` waits for the records of the other hosts, in ms.
const PATIENCE: u16 = 2000;
/// A sync in the background is stopped after this time.
const BACKGROUND_LIMIT: Duration = Duration::from_secs(120);
/// With more single objects than this, they are put into one file.
const LOOSE_OBJECTS: usize = 4000;

#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error("there is no shared repository yet. Run: trops setup --remote <url>")]
    NoRemote,
    #[error(
        "the branch {branch} of the shared repository holds other things, such as {other}/. trops needs a repository or a branch of its own. To choose a branch: trops setup --branch <name>"
    )]
    NotForRecords { branch: String, other: String },
    #[error(
        "{0} is already used in the shared repository, by another machine with the same name or by an earlier setup of this one. Nothing was sent. Choose a workspace of your own: trops setup --workspace <name>"
    )]
    Taken(String),
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    File(#[from] FileError),
    #[error(transparent)]
    Git(#[from] GitError),
    #[error(transparent)]
    Log(#[from] LogError),
    #[error(transparent)]
    Permission(#[from] PermissionError),
    #[error("cannot finish the deletion of records: {0}")]
    Deletion(#[from] Box<DeletionError>),
}

impl From<DeletionError> for SyncError {
    fn from(error: DeletionError) -> Self {
        Self::Deletion(Box::new(error))
    }
}

/// What a person said about sending records to this repository and branch.
#[derive(Debug, Clone, Copy)]
pub enum Answer<'a> {
    /// Nobody was asked. Records are only sent if this was allowed before.
    None,
    /// This may be sent, and from then on everything that is new.
    Yes(&'a Unsent),
    /// Only show what would be sent, also if it is allowed.
    OnlyShow,
}

/// How many records were exchanged.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Exchanged {
    pub sent: usize,
    pub received: usize,
    /// Where the received ones come from, such as `host2`.
    pub from: Vec<String>,
    /// Roots of this host that were not sent, because another machine uses
    /// the same name. From now on they are only kept here.
    pub left_out: Vec<String>,
    /// What was not sent, because it is not allowed yet or was only to be shown.
    pub unsent: Option<Unsent>,
}

/// How the last sync ended.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct State {
    /// The last one that worked.
    pub done: Option<Timestamp>,
    /// Why the last one did not work.
    pub error: Option<String>,
}

impl State {
    /// Only for information, so a broken file counts as none.
    pub fn load(dir: &TropsDir) -> Self {
        let json = fs::read(dir.sync_state()).unwrap_or_default();
        serde_json::from_slice(&json).unwrap_or_default()
    }

    fn save(&self, dir: &TropsDir) -> Result<(), SyncError> {
        let path = dir.sync_state();
        let json = serde_json::to_vec(self).expect("it has no odd keys");
        files::write_private(&path, &json).map_err(io_error(&path))
    }
}

/// Sends the new records of this host, and fetches those of the others.
///
/// It can be stopped at any point and run again. Without a permission, it still
/// fetches the records of the others.
///
/// In the `background`, it says with an empty line when it has the records of
/// the others. It gives up if another sync is running, or after some time.
pub fn sync(dir: &TropsDir, background: bool, answer: Answer) -> Result<Exchanged, SyncError> {
    let repo = Repo::new(dir.repo());
    if repo.remote()?.is_none() {
        return Err(SyncError::NoRemote);
    }
    // One at a time on this host. Commands are still recorded meanwhile.
    let _lock = if background {
        let Some(lock) = try_lock(&dir.sync_lock())? else {
            // The other one does the work.
            return Ok(Exchanged::default());
        };
        stop_later(dir.clone());
        lock
    } else {
        wait_for_others(dir)?
    };
    mark_time(dir)?;

    let result = exchange(dir, &repo, answer, || {
        if background {
            // Nobody may be waiting any more.
            let _ = io::stdout().write_all(b"\n");
            let _ = io::stdout().flush();
        }
    });
    let state = match &result {
        Ok(_) => State {
            done: Some(session::now()),
            error: None,
        },
        Err(error) => State {
            error: Some(error.to_string()),
            ..State::load(dir)
        },
    };
    state.save(dir)?;
    result
}

/// Waits until no sync is running on this host, and keeps others out until the
/// result is dropped.
pub fn wait_for_others(dir: &TropsDir) -> Result<File, SyncError> {
    let path = dir.sync_lock();
    let lock = open_lock(&path)?;
    lock.lock().map_err(io_error(&path))?;
    Ok(lock)
}

/// Starts a sync that goes on by itself, and waits a moment for the records of
/// the other hosts. Does nothing without a shared repository, or if the user
/// has turned this off.
pub fn start(dir: &TropsDir) -> Result<(), SyncError> {
    if !is_automatic(dir)? {
        return Ok(());
    }
    let mut child = in_background(dir, "--background", Stdio::piped())?;
    let answer = child.stdout.take().expect("it is a pipe");
    // After a failure, for example without a network, waiting is of no use.
    if State::load(dir).error.is_none() {
        // Also ends if the sync ends.
        let _ = poll(
            &mut [PollFd::new(answer.as_fd(), PollFlags::POLLIN)],
            PollTimeout::from(PATIENCE),
        );
    }
    Ok(())
}

/// Called after something was recorded. Makes sure that it is sent soon, and
/// returns at once.
pub fn start_sending(dir: &TropsDir) -> Result<(), SyncError> {
    // If a program is waiting already, it will send this record too.
    if !is_automatic(dir)? || try_lock(&dir.send_lock())?.is_none() {
        return Ok(());
    }
    in_background(dir, "--later", Stdio::null())?;
    Ok(())
}

/// Waits until the last sync is long enough ago, and then sends what is new.
///
/// Because of the wait, the last commands before a break are sent too.
pub fn send_later(dir: &TropsDir) -> Result<(), SyncError> {
    let Some(waiting) = try_lock(&dir.send_lock())? else {
        return Ok(());
    };
    // Nobody can be asked here.
    if !is_allowed(dir)? {
        return Ok(());
    }
    let pause = match Config::read(&dir.config())?.sync.seconds {
        Some(seconds) => Duration::from_secs(seconds.into()),
        None => usual_pause(&Repo::new(dir.repo()).remote()?.unwrap_or_default()),
    };
    // Another sync in the meantime starts the time again.
    while let Some(rest) = rest_of(dir, pause) {
        std::thread::sleep(rest);
    }
    // The user may have turned it off during the wait.
    if !is_automatic(dir)? {
        return Ok(());
    }
    if unsent(dir)? == 0 && !deletion::is_unsent(dir)? {
        return Ok(());
    }
    mark_time(dir)?;
    // A command that ends from now on may be too late for this sync, so it
    // starts the next one.
    drop(waiting);
    stop_later(dir.clone());
    sync(dir, false, Answer::None)?;
    Ok(())
}

/// A folder is asked more often than a server, because that costs little.
fn usual_pause(remote: &str) -> Duration {
    let is_folder = remote.starts_with('/') || remote.starts_with("file://");
    Duration::from_secs(if is_folder { 5 } else { 300 })
}

/// How long to wait until a sync is allowed. Nothing if it is now.
fn rest_of(dir: &TropsDir, pause: Duration) -> Option<Duration> {
    let last = fs::metadata(dir.sync_time()).ok()?.modified().ok()?;
    // If the clock was changed back, the last sync is in the future.
    let since = last.elapsed().ok()?;
    pause.checked_sub(since).filter(|rest| !rest.is_zero())
}

fn mark_time(dir: &TropsDir) -> Result<(), SyncError> {
    let path = dir.sync_time();
    files::write_private(&path, b"").map_err(io_error(&path))?;
    let file = OpenOptions::new().write(true).open(&path);
    file.and_then(|file| file.set_modified(std::time::SystemTime::now()))
        .map_err(io_error(&path))
}

/// Whether the records are exchanged without `trops sync`.
pub fn is_automatic(dir: &TropsDir) -> Result<bool, SyncError> {
    Ok(Repo::new(dir.repo()).is_shared() && Config::read(&dir.config())?.sync.automatic)
}

/// Nothing if another program holds it.
fn try_lock(path: &Path) -> Result<Option<File>, SyncError> {
    let file = open_lock(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(io_error(path)(error)),
    }
}

fn open_lock(path: &Path) -> Result<File, SyncError> {
    let mut options = OpenOptions::new();
    options.create(true).append(true).mode(0o600);
    options.open(path).map_err(io_error(path))
}

fn in_background(dir: &TropsDir, option: &str, output: Stdio) -> Result<Child, SyncError> {
    let program = std::env::current_exe().map_err(io_error(Path::new("trops")))?;
    let mut command = Command::new(program);
    command
        .args(["sync", option])
        .env("TROPS_DIR", dir.path())
        // So that no directory is kept in use.
        .current_dir("/")
        // It cannot ask for a password, neither here nor in a window.
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .stdin(Stdio::null())
        .stdout(output)
        .stderr(Stdio::null());
    // Without a terminal, so it is not stopped together with the shell.
    unsafe {
        command.pre_exec(|| {
            nix::unistd::setsid()?;
            Ok(())
        });
    }
    command.spawn().map_err(io_error(Path::new("trops")))
}

/// Stops this program with all that it has started, such as Git and SSH. A
/// connection that hangs must not keep the lock for ever.
fn stop_later(dir: TropsDir) {
    std::thread::spawn(move || {
        std::thread::sleep(BACKGROUND_LIMIT);
        let state = State {
            error: Some("the shared repository did not answer in time".to_owned()),
            ..State::load(&dir)
        };
        let _ = state.save(&dir);
        let _ = killpg(nix::unistd::getpgrp(), Signal::SIGTERM);
    });
}

fn exchange(
    dir: &TropsDir,
    repo: &Repo,
    answer: Answer,
    received: impl Fn(),
) -> Result<Exchanged, SyncError> {
    // The caller holds the lock of the sync, so this does not change meanwhile.
    let target = Target::of(repo)?.ok_or(SyncError::NoRemote)?;
    // Otherwise, the old copies of the logs could be sent.
    deletion::finish(dir)?;
    let before = repo.upstream()?;
    let here = repo.head()?;
    let mut roots = own_roots(dir)?;
    permission::take_over(dir, repo, &roots)?;
    let is_allowed = permission::is_allowed(dir, repo, &target, &roots)?;
    let mut unsent = None;
    let mut left_out = Vec::new();
    copy_logs(dir, repo, &roots)?;

    let mut failures = 0;
    let mut tries = 0;
    let mut last = None;
    let head = loop {
        repo.fetch()?;
        let upstream = repo.upstream()?;
        if let Some(upstream) = &upstream {
            check_purpose(repo, &repo.branch()?, upstream)?;
        }
        deletion::clean_unsent(dir)?;
        let head = {
            let _lock = lock(dir)?;
            let taken: Vec<Root> = repo
                .taken(upstream.as_deref(), &roots)?
                .into_iter()
                .cloned()
                .collect();
            if let Some(first) = taken.first()
                && taken.len() == roots.len()
            {
                return Err(SyncError::Taken(first.folder()));
            }
            for root in &taken {
                repo.keep(root)?;
                left_out.push(root.folder());
            }
            roots.retain(|root| !taken.contains(root));
            repo.rebase(upstream.as_deref(), &roots)?
        };
        received();
        if !is_allowed || matches!(answer, Answer::OnlyShow) {
            // Looked at again each time, because more can be recorded between
            // the question and this moment.
            let upstream = upstream.as_deref();
            let now = Unsent::between(repo, &target, !is_allowed, upstream, &head, &roots)?;
            if !matches!(answer, Answer::Yes(seen) if seen.covers(&now)) {
                unsent = Some(now);
                break head;
            }
        }
        if upstream.as_ref() == Some(&head) {
            break head;
        }
        let Err(error) = repo.push(&head) else {
            break head;
        };
        // Usually another host was faster. The next fetch shows it.
        failures = if last == Some(upstream.clone()) {
            failures + 1
        } else {
            1
        };
        last = Some(upstream);
        tries += 1;
        if failures == FAILURES || tries == TRIES {
            return Err(error.into());
        }
        // Not the same time on every host, or they would meet again.
        let wait = u64::from(std::process::id() % 200) + u64::from(failures) * 100;
        std::thread::sleep(Duration::from_millis(wait));
    };

    if !is_allowed && unsent.is_none() {
        permission::allow(dir, &target)?;
    }
    let is_sent = unsent.is_none();
    let lock = lock(dir)?;
    repo.pack(LOOSE_OBJECTS)?;
    let mut exchanged = Exchanged {
        left_out,
        unsent,
        ..Exchanged::default()
    };
    let is_own = |root: &str| roots.iter().any(|own| own.folder() == root);
    if is_sent {
        for (place, text) in repo.added_to_logs(before.as_deref(), &head)? {
            if roots.iter().any(|root| place.starts_with(root.folder())) {
                exchanged.sent += session_log::lines_with_records(&text).count();
            }
        }
    }
    // Not since the last fetch, because `trops setup` fetches too.
    for (root, records) in repo.new_lines(Some(&here), &head, "logs")? {
        if !is_own(&root) {
            exchanged.received += records;
            exchanged.from.push(root);
        }
    }
    drop(lock);
    // The commits from before were still needed until here.
    deletion::finish(dir)?;
    Ok(exchanged)
}

/// Whether another machine uses this root in a branch with this newest commit.
/// `is_new` if the root is not on this host yet.
pub fn is_taken(
    repo: &Repo,
    branch: &str,
    commit: Option<&str>,
    root: &Root,
    is_new: bool,
) -> Result<bool, SyncError> {
    let Some(commit) = commit else {
        return Ok(false);
    };
    check_purpose(repo, branch, commit)?;
    if is_new {
        let found = repo.find(commit, [root.folder()].into_iter())?;
        return Ok(found.iter().any(Option::is_some));
    }
    let taken = repo.taken(Some(commit), std::slice::from_ref(root))?;
    Ok(!taken.is_empty())
}

/// Changes to another branch of the shared repository, or of another one. All
/// records of this host are sent there with the next sync. The caller holds all
/// locks.
pub fn change_branch(
    dir: &TropsDir,
    url: &str,
    branch: &str,
    commit: Option<&str>,
) -> Result<(), SyncError> {
    let filter = deletion::filter(dir)?;
    let repo = Repo::new(dir.repo());
    repo.change_branch(url, branch, commit, &own_roots(dir)?, filter.as_ref())?;
    // It says how the last sync of the old branch ended.
    State::default().save(dir)
}

/// Whether records may be sent to the shared repository without a question.
pub fn is_allowed(dir: &TropsDir) -> Result<bool, SyncError> {
    let repo = Repo::new(dir.repo());
    let Some(target) = Target::of(&repo)? else {
        return Ok(false);
    };
    Ok(permission::is_allowed(
        dir,
        &repo,
        &target,
        &own_roots(dir)?,
    )?)
}

/// See `permission::take_over`.
pub(crate) fn take_over_permission(dir: &TropsDir) -> Result<(), SyncError> {
    let repo = Repo::new(dir.repo());
    Ok(permission::take_over(dir, &repo, &own_roots(dir)?)?)
}

/// Allows to send the records to the shared repository, and returns what the
/// next sync sends. Nothing if it was allowed before. The caller holds the lock
/// of the sync, but not that of the repository.
pub(crate) fn allow(dir: &TropsDir) -> Result<Option<Unsent>, SyncError> {
    let repo = Repo::new(dir.repo());
    let target = Target::of(&repo)?.ok_or(SyncError::NoRemote)?;
    let roots = own_roots(dir)?;
    if permission::is_allowed(dir, &repo, &target, &roots)? {
        return Ok(None);
    }
    deletion::finish(dir)?;
    copy_logs(dir, &repo, &roots)?;
    deletion::clean_unsent(dir)?;
    let (upstream, head) = (repo.upstream()?, repo.head()?);
    let unsent = Unsent::between(&repo, &target, true, upstream.as_deref(), &head, &roots)?;
    permission::allow(dir, &target)?;
    Ok(Some(unsent))
}

/// How many records of each other host are here, such as 4 of `host2`.
pub fn received_until_now(dir: &TropsDir) -> Result<Vec<(String, usize)>, SyncError> {
    let repo = Repo::new(dir.repo());
    let roots = own_roots(dir)?;
    let mut records = repo.new_lines(None, &repo.head()?, "logs")?;
    records.retain(|(root, _)| roots.iter().all(|own| own.folder() != *root));
    Ok(records)
}

/// The records that the other hosts cannot see yet.
#[derive(Debug, Default)]
pub struct Waiting {
    pub ids: HashSet<RecordId>,
    /// Also those that cannot be read here. They are sent all the same.
    pub count: usize,
}

/// What the next sync sends, as far as the shared branch is known here.
pub fn waiting(dir: &TropsDir) -> Result<Waiting, SyncError> {
    let mut waiting = Waiting::default();
    for text in unsent_parts(dir)? {
        for line in session_log::lines_with_records(&text) {
            waiting.ids.extend(session_log::id_in(line));
            waiting.count += 1;
        }
    }
    Ok(waiting)
}

/// How many records the other hosts cannot see yet.
pub fn unsent(dir: &TropsDir) -> Result<usize, SyncError> {
    let parts = unsent_parts(dir)?;
    let counts = parts
        .iter()
        .map(|text| session_log::lines_with_records(text).count());
    Ok(counts.sum())
}

/// The end of each log, from where the shared branch does not have it.
fn unsent_parts(dir: &TropsDir) -> Result<Vec<Vec<u8>>, SyncError> {
    let repo = Repo::new(dir.repo());
    let upstream = repo.upstream()?;
    let sent = match &upstream {
        Some(upstream) => repo.sizes(upstream)?,
        None => Default::default(),
    };
    let roots = own_roots(dir)?;
    let is_own = |place: &Path| roots.iter().any(|root| place.starts_with(root.folder()));
    let mut parts = Vec::new();
    for Log { path, place, .. } in logs(&dir.live())? {
        if !is_own(&place) {
            continue;
        }
        let from = sent.get(&place).copied().unwrap_or(0);
        let read = || {
            let mut file = File::open(&path)?;
            file.seek(SeekFrom::Start(from))?;
            let mut rest = Vec::new();
            file.read_to_end(&mut rest)?;
            Ok(rest)
        };
        parts.push(read().map_err(io_error(&path))?);
    }
    // After a change to another repository, the records of other hosts that are
    // here are sent there too.
    let others = repo.added_to_logs(upstream.as_deref(), &repo.head()?)?;
    let others = others.into_iter().filter(|(place, _)| !is_own(place));
    parts.extend(others.map(|(_, text)| text));
    Ok(parts)
}

/// The roots of this host. Those of others are not checked out here.
pub(crate) fn own_roots(dir: &TropsDir) -> Result<Vec<Root>, SyncError> {
    let repo = dir.repo();
    let mut roots = Vec::new();
    for entry in fs::read_dir(&repo).map_err(io_error(&repo))? {
        let path = entry.map_err(io_error(&repo))?.path();
        let Ok(json) = fs::read(path.join("root.json")) else {
            continue;
        };
        if let Ok(root) = serde_json::from_slice::<Root>(&json)
            && path.ends_with(root.folder())
        {
            roots.push(root);
        }
    }
    Ok(roots)
}

/// A log of this host.
pub(crate) struct Log {
    pub path: PathBuf,
    pub root: Root,
    /// In the repository.
    pub place: PathBuf,
}

/// Every log in this directory.
pub(crate) fn logs(directory: &Path) -> Result<Vec<Log>, SyncError> {
    let mut logs = Vec::new();
    for entry in fs::read_dir(directory).map_err(io_error(directory))? {
        let path = entry.map_err(io_error(directory))?.path();
        // The first line of a log can be missing for a moment, or after a crash.
        let Ok((first, session)) = session_log::first(&path) else {
            continue;
        };
        let (Ok(host), Ok(workspace)) = (
            session.host.parse(),
            session.workspace.map(|name| name.parse()).transpose(),
        ) else {
            continue;
        };
        let root = Root {
            host,
            user: session.user,
            workspace,
        };
        let month = first.time.strftime("%Y-%m").to_string();
        let name = format!("{}.jsonl", first.id.session);
        let place = Path::new(&root.folder()).join("logs").join(month);
        logs.push(Log {
            path,
            root,
            place: place.join(name),
        });
    }
    Ok(logs)
}

/// Commits what was added to the logs since the last sync.
fn copy_logs(dir: &TropsDir, repo: &Repo, roots: &[Root]) -> Result<(), SyncError> {
    let _lock = lock(dir)?;
    for Log { path, place, .. } in logs(&dir.live())? {
        // Its root was removed by hand.
        if !roots.iter().any(|root| place.starts_with(root.folder())) {
            continue;
        }
        let copy = dir.repo().join(&place);
        let size = |path: &Path| fs::metadata(path).map(|found| found.len()).ok();
        // Lines are only added, so the size is enough. `trops remove` changes
        // both files.
        if size(&path) == size(&copy) {
            continue;
        }
        let read = || {
            let mut file = File::open(&path)?;
            // Not in the middle of a line that is being written.
            file.lock_shared()?;
            let mut content = Vec::new();
            file.read_to_end(&mut content)?;
            Ok(content)
        };
        let content = read().map_err(io_error(&path))?;
        fs::create_dir_all(copy.parent().expect("it is in a root"))
            .and_then(|()| files::write_private(&copy, &content))
            .map_err(io_error(&copy))?;
    }
    // All of them, in case an earlier sync was stopped before its commit.
    let places = roots
        .iter()
        .map(|root| Path::new(&root.folder()).join("logs"));
    let places: Vec<PathBuf> = places
        .filter(|place| dir.repo().join(place).is_dir())
        .collect();
    Ok(repo.commit(&places, "Record the logs")?)
}

/// The records must not end up in a repository with source code, for example.
fn check_purpose(repo: &Repo, branch: &str, upstream: &str) -> Result<(), SyncError> {
    let folders = repo.folders(upstream)?;
    let files = folders.iter().map(|folder| format!("{folder}/root.json"));
    let found = repo.find(upstream, files)?;
    match folders.iter().zip(found).find(|(_, file)| file.is_none()) {
        Some((other, _)) => Err(SyncError::NotForRecords {
            branch: branch.to_owned(),
            other: other.clone(),
        }),
        None => Ok(()),
    }
}

fn lock(dir: &TropsDir) -> Result<File, SyncError> {
    git::lock(dir).map_err(io_error(&dir.repo_lock()))
}

fn io_error(path: &Path) -> impl FnOnce(io::Error) -> SyncError {
    let path = path.to_owned();
    |source| SyncError::Io { path, source }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_folder_is_asked_often() {
        for (remote, seconds) in [
            ("/home/user1/shared.git", 5),
            ("file:///srv/shared.git", 5),
            ("git@host9:records.git", 300),
            ("https://host9/records.git", 300),
        ] {
            assert_eq!(usual_pause(remote).as_secs(), seconds, "{remote}");
        }
    }
}
