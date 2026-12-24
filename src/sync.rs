//! Exchanges records with the other hosts through a shared Git repository.
//!
//! Recording goes on during a sync. The repository is only locked for the short
//! steps on this host, never while waiting for the network.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::AsFd;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use jiff::Timestamp;
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::sys::signal::{Signal, killpg};
use serde::{Deserialize, Serialize};

use crate::config::{Config, ConfigError, TropsDir};
use crate::files::{self, FileError};
use crate::git::{self, GitError, Repo};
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
        "the branch main of the shared repository holds other things, such as {0}/. trops needs a repository of its own"
    )]
    NotForRecords(String),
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
/// It can be stopped at any point and run again.
///
/// In the `background`, it says with an empty line when it has the records of
/// the others. It gives up if another sync is running, or after some time.
pub fn sync(dir: &TropsDir, background: bool) -> Result<Exchanged, SyncError> {
    let repo = Repo::new(dir.repo());
    if repo.remote()?.is_none() {
        return Err(SyncError::NoRemote);
    }
    // One at a time on this host. Commands are still recorded meanwhile.
    let path = dir.sync_lock();
    let lock = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&path);
    let lock = lock.map_err(io_error(&path))?;
    match background {
        false => lock.lock().map_err(io_error(&path))?,
        true => match lock.try_lock() {
            Ok(()) => stop_later(dir.clone()),
            // The other one does the work.
            Err(TryLockError::WouldBlock) => return Ok(Exchanged::default()),
            Err(TryLockError::Error(error)) => return Err(io_error(&path)(error)),
        },
    }

    let result = exchange(dir, &repo, || {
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

/// Starts a sync that goes on by itself, and waits a moment for the records of
/// the other hosts. Does nothing without a shared repository, or if the user
/// has turned this off.
pub fn start(dir: &TropsDir) -> Result<(), SyncError> {
    if !Config::read(&dir.config())?.sync.automatic || Repo::new(dir.repo()).remote()?.is_none() {
        return Ok(());
    }
    let program = std::env::current_exe().map_err(io_error(Path::new("trops")))?;
    let mut command = Command::new(program);
    command
        .args(["sync", "--background"])
        .env("TROPS_DIR", dir.path())
        // It cannot ask for a password, neither here nor in a window.
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // Without a terminal, so it is not stopped together with the shell.
    unsafe {
        command.pre_exec(|| {
            nix::unistd::setsid()?;
            Ok(())
        });
    }
    let mut child = command.spawn().map_err(io_error(Path::new("trops")))?;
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

fn exchange(dir: &TropsDir, repo: &Repo, received: impl Fn()) -> Result<Exchanged, SyncError> {
    let before = repo.upstream()?;
    let mut roots = own_roots(dir)?;
    let mut left_out = Vec::new();
    copy_logs(dir, repo, &roots)?;

    let mut failures = 0;
    let mut tries = 0;
    let mut last = None;
    let head = loop {
        repo.fetch()?;
        let upstream = repo.upstream()?;
        if let Some(upstream) = &upstream {
            check_purpose(repo, upstream)?;
        }
        let head = {
            let _lock = lock(dir)?;
            let taken: Vec<Root> = repo.taken(&roots)?.into_iter().cloned().collect();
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

    let _lock = lock(dir)?;
    repo.pack(LOOSE_OBJECTS)?;
    let mut exchanged = Exchanged {
        left_out,
        ..Exchanged::default()
    };
    for (root, records) in repo.new_lines(before.as_deref(), &head, "logs")? {
        if roots.iter().any(|own| own.folder() == root) {
            exchanged.sent += records;
        } else {
            exchanged.received += records;
            exchanged.from.push(root);
        }
    }
    Ok(exchanged)
}

/// Asks the shared repository whether another machine uses this root. `is_new`
/// if it is not on this host yet.
pub fn is_taken(repo: &Repo, root: &Root, is_new: bool) -> Result<bool, SyncError> {
    repo.fetch()?;
    if let Some(upstream) = repo.upstream()? {
        check_purpose(repo, &upstream)?;
        if is_new {
            let found = repo.find(&upstream, [root.folder()].into_iter())?;
            return Ok(found.iter().any(Option::is_some));
        }
    }
    Ok(!repo.taken(std::slice::from_ref(root))?.is_empty())
}

/// How many records the other hosts cannot see yet.
pub fn unsent(dir: &TropsDir) -> Result<usize, SyncError> {
    let repo = Repo::new(dir.repo());
    let sent = match repo.upstream()? {
        Some(upstream) => repo.sizes(&upstream)?,
        None => Default::default(),
    };
    let roots = own_roots(dir)?;
    let mut records = 0;
    for (path, place) in logs(dir)? {
        if !roots.iter().any(|root| place.starts_with(root.folder())) {
            continue;
        }
        let from = sent.get(&place).copied().unwrap_or(0);
        let count = || {
            let mut file = File::open(&path)?;
            file.seek(SeekFrom::Start(from))?;
            let mut rest = Vec::new();
            file.read_to_end(&mut rest)?;
            Ok(rest.iter().filter(|byte| **byte == b'\n').count())
        };
        records += count().map_err(io_error(&path))?;
    }
    Ok(records)
}

/// The roots of this host. Those of others are not checked out here.
fn own_roots(dir: &TropsDir) -> Result<Vec<Root>, SyncError> {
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

/// Every log on this host, and its place in the repository.
fn logs(dir: &TropsDir) -> Result<Vec<(PathBuf, PathBuf)>, SyncError> {
    let live = dir.live();
    let mut logs = Vec::new();
    for entry in fs::read_dir(&live).map_err(io_error(&live))? {
        let path = entry.map_err(io_error(&live))?.path();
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
        logs.push((path, place.join(name)));
    }
    Ok(logs)
}

/// Commits what was added to the logs since the last sync.
fn copy_logs(dir: &TropsDir, repo: &Repo, roots: &[Root]) -> Result<(), SyncError> {
    let _lock = lock(dir)?;
    for (path, place) in logs(dir)? {
        // Its root was removed by hand.
        if !roots.iter().any(|root| place.starts_with(root.folder())) {
            continue;
        }
        let copy = dir.repo().join(&place);
        let size = |path: &Path| fs::metadata(path).map(|found| found.len()).ok();
        // Lines are only added, so the size is enough.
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
fn check_purpose(repo: &Repo, upstream: &str) -> Result<(), SyncError> {
    let folders = repo.folders(upstream)?;
    let files = folders.iter().map(|folder| format!("{folder}/root.json"));
    let found = repo.find(upstream, files)?;
    match folders.iter().zip(found).find(|(_, file)| file.is_none()) {
        Some((other, _)) => Err(SyncError::NotForRecords(other.clone())),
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
