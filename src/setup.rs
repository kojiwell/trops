//! Prepares the trops directory and the root of this host.

use std::fmt;
use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

use crate::config::{Config, ConfigError, TropsDir};
use crate::deletion;
use crate::git::{self, GitError, Repo};
use crate::network_disk;
use crate::permission::Unsent;
use crate::root::{InvalidName, Name, Root};
use crate::sync::{self, SyncError};
use crate::users;

#[derive(Debug, thiserror::Error)]
pub enum SetupError {
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error(
        "{} belongs to {owner}. Each user needs a trops directory of their own: set TROPS_DIR to another place, and use --workspace <name> so that your records stay apart",
        path.display()
    )]
    OtherOwner { path: PathBuf, owner: String },
    #[error(
        "{} already holds other files, and trops did not change them. They may belong to an older trops. Set TROPS_DIR to a new or empty directory",
        path.display()
    )]
    NotOurs { path: PathBuf },
    #[error(
        "{} is inside {}, which is a trops directory itself. If you have just moved that one, wait a minute and try again, because NFS can still show the old place. Otherwise move it first, or set TROPS_DIR to another place",
        path.display(),
        outer.display()
    )]
    Inside { path: PathBuf, outer: PathBuf },
    #[error(
        "{folder} is already used by {} on {}. Choose a workspace of your own: trops setup --workspace <name>",
        owner.user,
        owner.host
    )]
    Taken { folder: String, owner: Box<Root> },
    #[error(
        "{0} is already used in the shared repository, by another machine with the same name or by an earlier setup of this one. Choose a workspace of your own: trops setup --workspace <name>"
    )]
    TakenElsewhere(String),
    #[error("{0}")]
    Sync(SyncError),
    #[error("{0:?} cannot be the name of a branch. Choose one that Git allows, such as trops")]
    NotABranch(String),
    #[error(
        "there is no shared repository yet, so a branch cannot be chosen. Give both: trops setup --remote <url> --branch <name>"
    )]
    BranchWithoutRemote,
    #[error(
        "there is no shared repository yet that records could be sent to. Give both: trops setup --remote <url> --yes"
    )]
    YesWithoutRemote,
    #[error(
        "{} is written in a way that trops cannot change. Write automatic = {automatic} there yourself, below [sync]",
        path.display()
    )]
    Setting { path: PathBuf, automatic: bool },
    #[error("cannot understand {}: {source}", path.display())]
    BrokenRoot {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error("{0} is not set up yet. Run: {1}")]
    NotSetUp(String, String),
    #[error(transparent)]
    Name(#[from] InvalidName),
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Git(#[from] GitError),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Setup {
    pub root: Root,
    /// `false` when everything was there before.
    pub is_new: bool,
    /// Why the shared repository could not be asked whether the name is free.
    pub unchecked: Option<String>,
    /// The branch that was shared before, if this changed it.
    pub old_branch: Option<String>,
    /// What `yes` has allowed to be sent, if it was not allowed before.
    pub allowed: Option<Unsent>,
}

/// Can be run again at any time. It completes what is missing, and it adds a
/// root when another workspace is given. With `yes`, the records may be sent to
/// the shared repository without a question.
pub fn setup(
    dir: &TropsDir,
    workspace: Option<Name>,
    remote: Option<&str>,
    branch: Option<&str>,
    yes: bool,
) -> Result<Setup, SetupError> {
    // Everything that can be refused is checked before anything is written.
    let config = existing_config(dir)?;
    let is_new_directory = config.is_none();
    if is_new_directory && let Some(outer) = outer_directory(dir.path()) {
        return Err(SetupError::Inside {
            path: dir.path().to_owned(),
            outer: outer.to_owned(),
        });
    }
    let host = match config {
        Some(config) => config.host,
        None => Name::of_this_host()?,
    };
    let root = root_of_this_user(host, workspace);
    let root_file = Path::new(&root.folder()).join("root.json");
    let is_new_root = !is_root_ours(&dir.repo().join(&root_file), &root)?;
    let repo = Repo::new(dir.repo());
    if let Some(branch) = branch {
        if !git::is_branch_name(branch)? {
            return Err(SetupError::NotABranch(branch.to_owned()));
        }
        if remote.is_none() && !repo.is_shared() {
            return Err(SetupError::BranchWithoutRemote);
        }
    }

    if yes && remote.is_none() && !repo.is_shared() {
        return Err(SetupError::YesWithoutRemote);
    }

    create_directory(dir.path())?;
    if is_new_directory {
        // First, because it marks the directory as ours if setup is stopped.
        write(&dir.config(), &Config::new_file(&root.host))?;
    }
    for path in [dir.live(), dir.repo(), dir.read_state()] {
        create_directory(&path)?;
    }

    // A sync that is running would send the records to a branch or a repository
    // that this was not allowed for.
    let is_about_sharing = remote.is_some() || branch.is_some() || yes;
    let _sync = if is_about_sharing {
        Some(sync::wait_for_others(dir).map_err(SetupError::Sync)?)
    } else {
        None
    };
    // In this order, because the other one is needed for each step in between.
    let recording = if is_about_sharing && !is_new_directory {
        deletion::finish(dir).map_err(|error| SetupError::Sync(error.into()))?;
        Some(deletion::no_recording(dir).map_err(io_error(&dir.recording_lock()))?)
    } else {
        None
    };
    let lock = git::lock(dir).map_err(io_error(&dir.repo_lock()))?;
    repo.init(&root.user, root.host.as_ref())?;
    if is_about_sharing {
        sync::take_over_permission(dir).map_err(SetupError::Sync)?;
    }
    let before = repo.remote()?;
    let old_branch = repo.branch()?;
    let address = remote.map(full_address).transpose()?;
    let mut unchecked = None;
    let mut check = |branch: &str, commit: Result<Option<String>, GitError>| {
        let taken = commit.map_err(SyncError::from).and_then(|commit| {
            let is_taken = sync::is_taken(&repo, branch, commit.as_deref(), &root, is_new_root)?;
            Ok((is_taken, commit))
        });
        match taken {
            Ok((false, commit)) => Ok(commit),
            Ok((true, _)) => Err(SetupError::TakenElsewhere(root.folder())),
            Err(error @ SyncError::NotForRecords { .. }) => Err(SetupError::Sync(error)),
            Err(error) => {
                unchecked = Some(error.to_string());
                Ok(None)
            }
        }
    };
    let new_branch = branch.filter(|branch| before.is_none() || *branch != old_branch);
    if let Some(branch) = new_branch
        && let Some(url) = address.as_ref().or(before.as_ref())
    {
        // If the branch is refused, the old one stays in use.
        let commit = check(branch, repo.fetch_other(url, branch))?;
        if !is_new_root {
            // In case an earlier setup was stopped before its commit.
            repo.commit(&[&root_file], &format!("Set up {}", root.folder()))?;
        }
        sync::change_branch(dir, url, branch, commit.as_deref()).map_err(SetupError::Sync)?;
    } else {
        if let Some(url) = &address {
            repo.set_remote(url)?;
        }
        if repo.remote()?.is_some() {
            check(&old_branch, repo.fetch().and_then(|()| repo.upstream()))?;
        }
    }
    if is_new_root {
        create_directory(&dir.repo().join(root.folder()))?;
        let json = serde_json::to_string(&root).expect("a root is always valid JSON");
        write(&dir.repo().join(&root_file), &(json + "\n"))?;
    }
    repo.commit(&[&root_file], &format!("Set up {}", root.folder()))?;
    drop(lock);
    drop(recording);
    let allowed = if yes {
        sync::allow(dir).map_err(SetupError::Sync)?
    } else {
        None
    };

    Ok(Setup {
        root,
        is_new: is_new_directory || is_new_root,
        unchecked,
        old_branch: new_branch.and(before).map(|_| old_branch),
        allowed,
    })
}

/// Whether trops was set up here before.
pub fn is_set_up(dir: &TropsDir) -> Result<bool, SetupError> {
    Ok(existing_config(dir)?.is_some())
}

/// Turns the automatic sync on or off in the settings.
pub fn set_automatic(dir: &TropsDir, automatic: bool) -> Result<(), SetupError> {
    // The file can be a link to another place.
    let path = dir.config();
    let path = fs::canonicalize(&path).map_err(io_error(&path))?;
    let text = fs::read_to_string(&path).map_err(io_error(&path))?;
    let Some(changed) = Config::with_automatic(&text, automatic) else {
        return Err(SetupError::Setting { path, automatic });
    };
    if changed == text {
        return Ok(());
    }
    // In one step, because every command reads it.
    let new = path.with_extension("toml.new");
    let permissions = fs::metadata(&path).map_err(io_error(&path))?.permissions();
    write(&new, &changed)?;
    fs::set_permissions(&new, permissions)
        .and_then(|()| fs::rename(&new, &path))
        .map_err(io_error(&path))
}

/// Hosts with the same home directory must not share a trops directory: what is
/// done on one of them would count as the work of the other.
#[derive(Debug, PartialEq, Eq)]
pub struct OtherHost {
    path: PathBuf,
    set_up_on: Name,
    here: Name,
}

impl fmt::Display for OtherHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} was set up on {}, but this is {}. What you do here is recorded as the work of {}. If both hosts use the same home directory, give each one a trops directory of its own, as \"Hosts with the same home directory\" in the guide explains",
            self.path.display(),
            self.set_up_on,
            self.here,
            self.set_up_on,
        )
    }
}

/// Nothing if the directory is on a disk of this computer. There, only the name
/// of the host has changed, which is fine.
pub fn other_host(dir: &TropsDir) -> Result<Option<OtherHost>, SetupError> {
    let Some(config) = existing_config(dir)? else {
        return Ok(None);
    };
    let Ok(here) = Name::of_this_host() else {
        return Ok(None);
    };
    if config.host == here || !network_disk::has(dir.path()) {
        return Ok(None);
    }
    Ok(Some(OtherHost {
        path: dir.path().to_owned(),
        set_up_on: config.host,
        here,
    }))
}

/// The name of this host in the records. Fails if trops is not set up.
pub fn host(dir: &TropsDir) -> Result<Name, SetupError> {
    match existing_config(dir)? {
        Some(config) => Ok(config.host),
        None => Err(SetupError::NotSetUp(
            "trops".to_owned(),
            "trops setup".to_owned(),
        )),
    }
}

/// The root for new records. It must have been set up before.
pub fn existing_root(dir: &TropsDir, workspace: Option<Name>) -> Result<Root, SetupError> {
    let advice = match &workspace {
        Some(workspace) => format!("trops setup --workspace {workspace}"),
        None => "trops setup".to_owned(),
    };
    let Some(config) = existing_config(dir)? else {
        return Err(SetupError::NotSetUp("trops".to_owned(), advice));
    };
    let root = root_of_this_user(config.host, workspace);
    let file = dir.repo().join(root.folder()).join("root.json");
    if is_root_ours(&file, &root)? {
        Ok(root)
    } else {
        Err(SetupError::NotSetUp(root.folder(), advice))
    }
}

/// Git would look for `../shared.git` from its own directory.
fn full_address(remote: &str) -> Result<String, SetupError> {
    let path = Path::new(remote);
    if path.is_absolute() || !path.exists() {
        return Ok(remote.to_owned());
    }
    let path = std::path::absolute(path).map_err(io_error(path))?;
    Ok(path.to_string_lossy().into_owned())
}

fn root_of_this_user(host: Name, workspace: Option<Name>) -> Root {
    Root {
        host,
        user: users::user_name(users::current_id()),
        workspace,
    }
}

/// Reads the settings, or finds out that the directory is free to use.
fn existing_config(dir: &TropsDir) -> Result<Option<Config>, SetupError> {
    let path = dir.path();
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(io_error(path)(source)),
    };
    // With `sudo`, for example, HOME can still be that of the usual user.
    if metadata.uid() != users::current_id() {
        return Err(SetupError::OtherOwner {
            path: path.to_owned(),
            owner: users::user_name(metadata.uid()),
        });
    }
    if dir.config().exists() {
        return Ok(Some(Config::read(&dir.config())?));
    }
    let mut entries = fs::read_dir(path).map_err(io_error(path))?;
    if entries.next().is_some() {
        return Err(SetupError::NotOurs {
            path: path.to_owned(),
        });
    }
    Ok(None)
}

/// The trops directory that this one would be in. This happens if the
/// directories of several hosts are put into the one that they shared before.
fn outer_directory(path: &Path) -> Option<&Path> {
    path.ancestors()
        .skip(1)
        .find(|outer| outer.join("config.toml").exists() && outer.join("live").is_dir())
}

/// Whether this root was set up before. Fails if it belongs to someone else.
fn is_root_ours(path: &Path, root: &Root) -> Result<bool, SetupError> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(source) => return Err(io_error(path)(source)),
    };
    let owner: Root = serde_json::from_str(&text).map_err(|source| SetupError::BrokenRoot {
        path: path.to_owned(),
        source,
    })?;
    if owner == *root {
        Ok(true)
    } else {
        Err(SetupError::Taken {
            folder: root.folder(),
            owner: Box::new(owner),
        })
    }
}

/// Records can hold private details, so only the user can enter.
fn create_directory(path: &Path) -> Result<(), SetupError> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(io_error(path))
}

fn write(path: &Path, text: &str) -> Result<(), SetupError> {
    fs::write(path, text).map_err(io_error(path))
}

fn io_error(path: &Path) -> impl FnOnce(io::Error) -> SetupError {
    let path = path.to_owned();
    |source| SetupError::Io { path, source }
}
