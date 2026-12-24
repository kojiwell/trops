//! Stores versions of files in the local repository.

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

use crate::config::TropsDir;
use crate::git::{self, GitError, Repo};
use crate::record::{FileState, Skipped};
use crate::root::Root;
use crate::secret_files::SecretFiles;
use crate::users;

#[derive(Debug, thiserror::Error)]
pub enum FileError {
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("{} is not a regular file", path.display())]
    NotAFile { path: PathBuf },
    #[error(transparent)]
    Git(#[from] GitError),
}

/// A file as it was at one moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub path: PathBuf,
    /// Nothing if the file did not exist.
    pub state: Option<FileState>,
    /// Why `state` has no content ID.
    pub skipped: Option<Skipped>,
}

pub struct Store<'a> {
    dir: &'a TropsDir,
    root: &'a Root,
    secret_files: &'a SecretFiles,
}

impl<'a> Store<'a> {
    pub fn new(dir: &'a TropsDir, root: &'a Root, secret_files: &'a SecretFiles) -> Self {
        Self {
            dir,
            root,
            secret_files,
        }
    }

    /// Commits the content of the file as it is now, and says what it is.
    ///
    /// For a secret file, only the owner, group and mode are returned, and
    /// nothing is stored.
    pub fn record(&self, path: &Path) -> Result<Version, FileError> {
        let path = full_path(path).map_err(io_error(path))?;
        let metadata = match fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Version {
                    path,
                    state: None,
                    skipped: None,
                });
            }
            Err(source) => return Err(io_error(&path)(source)),
        };
        // Also because opening a pipe would wait for the other side.
        if !metadata.is_file() {
            return Err(FileError::NotAFile { path });
        }
        // A listed file is not even opened.
        if self
            .secret_files
            .is_listed(&path)
            .map_err(io_error(&path))?
        {
            return Ok(secret(path, &metadata));
        }

        // Owner and mode are read again, so that they belong to the content.
        let (metadata, content) = read(&path).map_err(io_error(&path))?;
        let is_secret = self.secret_files.is_secret(&path, &content);
        if is_secret.map_err(io_error(&path))? {
            return Ok(secret(path, &metadata));
        }
        let blob = self.commit(&path, &content)?;
        Ok(Version {
            state: Some(FileState {
                blob: Some(blob),
                ..state(&metadata)
            }),
            path,
            skipped: None,
        })
    }

    /// Returns the ID of the content.
    fn commit(&self, path: &Path, content: &[u8]) -> Result<String, FileError> {
        let in_repo = self.place_in_repo(path);
        let copy = self.dir.repo().join(&in_repo);
        let repo = Repo::new(self.dir.repo());

        let _lock = git::lock(self.dir).map_err(io_error(&self.dir.repo_lock()))?;
        make_room(&self.dir.repo(), &in_repo).map_err(io_error(&copy))?;
        write_private(&copy, content).map_err(io_error(&copy))?;
        repo.commit(&in_repo, &format!("Record {}", path.display()))?;
        Ok(repo.blob_id(&in_repo)?)
    }

    /// `/etc/hosts` is kept in `host1/files/etc/hosts`.
    fn place_in_repo(&self, path: &Path) -> PathBuf {
        let mut place = Path::new(&self.root.folder()).join("files");
        for part in path.components() {
            if let Component::Normal(name) = part {
                // Git does not accept this name inside a repository.
                let is_git = name.eq_ignore_ascii_case(".git");
                place.push(if is_git { OsStr::new("_git") } else { name });
            }
        }
        place
    }
}

/// The path as the user knows it, without `..`. Links are not followed, so
/// `/etc/hosts` stays the same on macOS, where `/etc` is a link.
fn full_path(path: &Path) -> io::Result<PathBuf> {
    let path = std::path::absolute(path)?;
    if !path.components().any(|part| part == Component::ParentDir) {
        return Ok(path);
    }
    // `a/link/..` is not always `a`, so here the links have to be followed.
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => Ok(parent.canonicalize()?.join(name)),
        _ => path.canonicalize(),
    }
}

fn read(path: &Path) -> io::Result<(fs::Metadata, Vec<u8>)> {
    let mut file = File::open(path)?;
    let metadata = file.metadata()?;
    let mut content = Vec::new();
    file.read_to_end(&mut content)?;
    Ok((metadata, content))
}

fn state(metadata: &fs::Metadata) -> FileState {
    FileState {
        blob: None,
        owner: users::user_name(metadata.uid()),
        group: users::group_name(metadata.gid()),
        mode: format!("{:04o}", metadata.mode() & 0o7777),
    }
}

fn secret(path: PathBuf, metadata: &fs::Metadata) -> Version {
    Version {
        path,
        state: Some(state(metadata)),
        skipped: Some(Skipped::Secret),
    }
}

/// Removes older copies that are in the way: a file that is a directory now,
/// or the other way round. They stay in the history.
fn make_room(repo: &Path, in_repo: &Path) -> io::Result<()> {
    let mut place = repo.to_owned();
    let parent = in_repo.parent().unwrap_or(Path::new(""));
    for part in parent.components() {
        place.push(part);
        if fs::symlink_metadata(&place).is_ok_and(|found| !found.is_dir()) {
            fs::remove_file(&place)?;
        }
    }
    let copy = repo.join(in_repo);
    if fs::symlink_metadata(&copy).is_ok_and(|found| found.is_dir()) {
        fs::remove_dir_all(&copy)?;
    }
    fs::create_dir_all(place)
}

fn write_private(path: &Path, content: &[u8]) -> io::Result<()> {
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?
        .write_all(content)
}

fn io_error(path: &Path) -> impl FnOnce(io::Error) -> FileError {
    let path = path.to_owned();
    |source| FileError::Io { path, source }
}
