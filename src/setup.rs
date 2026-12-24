//! Prepares the trops directory and the root of this host.

use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

use crate::config::{Config, ConfigError, TropsDir};
use crate::git::{self, GitError, Repo};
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
    NotForRecords(SyncError),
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
}

/// Can be run again at any time. It completes what is missing, and it adds a
/// root when another workspace is given.
pub fn setup(
    dir: &TropsDir,
    workspace: Option<Name>,
    remote: Option<&str>,
) -> Result<Setup, SetupError> {
    // Everything that can be refused is checked before anything is written.
    let config = existing_config(dir)?;
    let is_new_directory = config.is_none();
    let host = match config {
        Some(config) => config.host,
        None => Name::of_this_host()?,
    };
    let root = root_of_this_user(host, workspace);
    let root_file = Path::new(&root.folder()).join("root.json");
    let is_new_root = !is_root_ours(&dir.repo().join(&root_file), &root)?;

    create_directory(dir.path())?;
    if is_new_directory {
        // First, because it marks the directory as ours if setup is stopped.
        write(&dir.config(), &Config::new_file(&root.host))?;
    }
    for path in [dir.live(), dir.repo(), dir.read_state()] {
        create_directory(&path)?;
    }

    let _lock = git::lock(dir).map_err(io_error(&dir.repo_lock()))?;
    let repo = Repo::new(dir.repo());
    repo.init(&root.user, root.host.as_ref())?;
    if let Some(remote) = remote {
        repo.set_remote(&full_address(remote)?)?;
    }
    let mut unchecked = None;
    if repo.remote()?.is_some() {
        match sync::is_taken(&repo, &root, is_new_root) {
            Ok(false) => {}
            Ok(true) => return Err(SetupError::TakenElsewhere(root.folder())),
            Err(error @ SyncError::NotForRecords(_)) => {
                return Err(SetupError::NotForRecords(error));
            }
            Err(error) => unchecked = Some(error.to_string()),
        }
    }
    if is_new_root {
        create_directory(&dir.repo().join(root.folder()))?;
        let json = serde_json::to_string(&root).expect("a root is always valid JSON");
        write(&dir.repo().join(&root_file), &(json + "\n"))?;
        repo.include(&root)?;
    }
    repo.commit(&[&root_file], &format!("Set up {}", root.folder()))?;

    Ok(Setup {
        root,
        is_new: is_new_directory || is_new_root,
        unchecked,
    })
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
