//! Stores versions of files in the local repository.

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::binary_files::BinaryFiles;
use crate::commit_message;
use crate::config::{Config, TropsDir};
use crate::git::{self, GitError, Repo};
use crate::no_content::NoContent;
use crate::record::{FileState, SessionId, Skipped};
use crate::root::Root;
use crate::secret_files::SecretFiles;
use crate::tags;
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

/// Larger files are recorded without their content.
pub const LIMIT: u64 = 1_000_000;

/// What was found at a path at one moment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Found {
    Missing,
    /// A directory, a pipe and so on.
    NotAFile,
    /// In a directory that this user cannot enter.
    Unknown,
    File(Box<FoundFile>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundFile {
    pub stat: Stat,
    /// Without a content ID, unless this version is stored already.
    pub state: FileState,
    /// Why there is no content.
    pub skipped: Option<Skipped>,
    #[serde(skip)]
    pub content: Option<Vec<u8>>,
    /// Tells whether the content changed, if it is not kept. It is only needed
    /// while a command runs, and does not go into the records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
}

/// Which content is not recorded.
#[derive(Debug, Clone)]
pub struct Rules {
    pub secret_files: SecretFiles,
    pub no_content: NoContent,
    pub binary_files: BinaryFiles,
}

/// If nothing in here changed, the file did not change.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Stat {
    device: u64,
    inode: u64,
    pub size: u64,
    /// Seconds and nanoseconds.
    pub modified: (i64, i64),
    pub changed: (i64, i64),
}

impl Stat {
    fn new(metadata: &fs::Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            size: metadata.size(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        }
    }

    /// Whether both are of the same file, and not of another one in its place.
    pub fn is_same_file(&self, other: &Self) -> bool {
        (self.device, self.inode) == (other.device, other.inode)
    }

    /// Whether it changed just now. It could then change once more without
    /// having other values.
    pub(crate) fn is_recent(&self) -> bool {
        const CLOCK_STEP: Duration = Duration::from_millis(20);

        let (seconds, nanoseconds) = self.changed;
        let changed = Duration::new(
            seconds.try_into().unwrap_or(0),
            nanoseconds.try_into().unwrap_or(0),
        );
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        changed + CLOCK_STEP >= now.unwrap_or_default()
    }

    pub(crate) fn device(&self) -> u64 {
        self.device
    }

    /// Reads only the information about the file, not its content.
    pub fn of(path: &Path) -> Option<Self> {
        fs::metadata(path).ok().map(|found| Self::new(&found))
    }
}

/// Writes a `Stat` as a list of numbers. Names would take most of the time to
/// read a file with very many of them.
pub(crate) mod stat_as_list {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::Stat;

    type List = (u64, u64, u64, (i64, i64), (i64, i64));

    pub fn serialize<S: Serializer>(stat: &Option<Stat>, to: S) -> Result<S::Ok, S::Error> {
        let list = stat.as_ref().map(|stat| -> List {
            let (modified, changed) = (stat.modified, stat.changed);
            (stat.device, stat.inode, stat.size, modified, changed)
        });
        list.serialize(to)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Stat>, D::Error> {
        let list = Option::<List>::deserialize(from)?;
        Ok(list.map(|(device, inode, size, modified, changed)| Stat {
            device,
            inode,
            size,
            modified,
            changed,
        }))
    }
}

/// Reads a file, but not the content of a secret one. Nothing is stored.
pub fn look(path: &Path, rules: &Rules) -> io::Result<Found> {
    let secret_files = &rules.secret_files;
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) => {
            return match error.kind() {
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => Ok(Found::Missing),
                io::ErrorKind::PermissionDenied => Ok(Found::Unknown),
                _ => Err(error),
            };
        }
    };
    // Also because opening a pipe would wait for the other side.
    if !metadata.is_file() {
        return Ok(Found::NotAFile);
    }
    let skipped = |metadata: &fs::Metadata, reason| {
        Ok(Found::File(Box::new(FoundFile {
            stat: Stat::new(metadata),
            state: state(metadata),
            skipped: Some(reason),
            content: None,
            hash: None,
        })))
    };
    let is_denied = |error: &io::Error| error.kind() == io::ErrorKind::PermissionDenied;

    // A listed file is not even opened.
    match secret_files.is_listed(path) {
        Ok(false) => {}
        Ok(true) => return skipped(&metadata, Skipped::Secret),
        Err(error) if is_denied(&error) => return skipped(&metadata, Skipped::Unreadable),
        Err(error) => return Err(error),
    }
    // Owner and mode are read again, so that they belong to the content.
    let (metadata, content) = match read(path) {
        Ok(result) => result,
        Err(error) if is_denied(&error) => return skipped(&metadata, Skipped::Unreadable),
        Err(error) => return Err(error),
    };
    // A private key is found even in the part that was read.
    if secret_files.is_secret(path, &content)? {
        return skipped(&metadata, Skipped::Secret);
    }
    let is_too_large = content.len() as u64 > LIMIT;
    // The hash still tells later whether the content changed.
    let not_wanted = |reason| {
        Ok(Found::File(Box::new(FoundFile {
            stat: Stat::new(&metadata),
            state: state(&metadata),
            skipped: Some(reason),
            content: None,
            hash: (!is_too_large).then(|| git::blob_id(&content)),
        })))
    };
    if rules.no_content.covers(path)? {
        return not_wanted(Skipped::NoContent);
    }
    if is_too_large {
        return skipped(&metadata, Skipped::TooLarge);
    }
    if rules.binary_files.leaves_out(path, &content) {
        return not_wanted(Skipped::Binary);
    }
    Ok(Found::File(Box::new(FoundFile {
        stat: Stat::new(&metadata),
        state: state(&metadata),
        skipped: None,
        content: Some(content),
        hash: None,
    })))
}

/// The file, if it is exactly as in this state. This needs no rules, which take
/// time to make. It is only for content that the rules of now have let through.
pub(crate) fn look_if_same(path: &Path, recorded: &FileState) -> Option<FoundFile> {
    if !fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let (metadata, content) = read(path).ok()?;
    let blob = Some(git::blob_id(&content));
    let now = state(&metadata);
    let is_same = *recorded
        == FileState {
            blob: blob.clone(),
            ..now.clone()
        };
    is_same.then(|| FoundFile {
        stat: Stat::new(&metadata),
        state: now,
        skipped: None,
        content: None,
        hash: blob,
    })
}

/// A file as it was at one moment, with its content in the repository.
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
    /// For the messages of the commits.
    tags: Vec<String>,
}

impl<'a> Store<'a> {
    pub fn new(dir: &'a TropsDir, root: &'a Root) -> Self {
        let tags = Vec::new();
        Self { dir, root, tags }
    }

    /// Adds the tags that are set in the session to the messages from now on,
    /// unless the user has turned this off. A record is worth more than its
    /// message, so a problem here stops nothing.
    pub fn with_tags_of(mut self, session: &SessionId) -> Self {
        let config = Config::read(&self.dir.config());
        if config.is_ok_and(|config| config.tags.in_commits) {
            self.tags = tags::current(self.dir, session).unwrap_or_default();
        }
        self
    }

    /// Commits the content of the file as it is now, and says what it is.
    ///
    /// Without its content, only the owner, group and mode are returned, and
    /// nothing is stored.
    pub fn record(&self, path: &Path, rules: &Rules) -> Result<Version, FileError> {
        let path = full_path(path).map_err(io_error(path))?;
        let file = match look(&path, rules).map_err(io_error(&path))? {
            Found::File(file) => file,
            Found::Missing => {
                return Ok(Version {
                    path,
                    state: None,
                    skipped: None,
                });
            }
            Found::NotAFile => return Err(FileError::NotAFile { path }),
            Found::Unknown => {
                return Err(io_error(&path)(io::ErrorKind::PermissionDenied.into()));
            }
        };
        if let Some(content) = &file.content {
            self.save(&[(&path, Some(content))])?;
        }
        Ok(Version {
            state: Some(file.state_with_blob()),
            path,
            skipped: file.skipped,
        })
    }

    /// Commits these files together. Those without content were deleted, so
    /// their copy goes away. Earlier versions stay in the history. The caller
    /// holds `deletion::recording`.
    pub fn save(&self, files: &[(&Path, Option<&[u8]>)]) -> Result<(), FileError> {
        let repo = self.dir.repo();
        let _lock = git::lock(self.dir).map_err(io_error(&self.dir.repo_lock()))?;
        let mut places = Vec::new();
        for (path, content) in files {
            let place = self.place_in_repo(path);
            let copy = repo.join(&place);
            match content {
                Some(content) => {
                    make_room(&repo, &place)
                        .and_then(|()| write_private(&copy, content))
                        .map_err(io_error(&copy))?;
                }
                None => match fs::symlink_metadata(&copy) {
                    Ok(found) if !found.is_dir() => {
                        fs::remove_file(&copy).map_err(io_error(&copy))?;
                    }
                    _ => continue,
                },
            }
            places.push(place);
        }
        let files: Vec<&Path> = files.iter().map(|(path, _)| *path).collect();
        let message = commit_message::new(&files, &self.tags);
        Ok(Repo::new(repo).commit(&places, &message)?)
    }

    /// Commits an earlier version, and then the one that was there again. The
    /// caller holds `deletion::recording`.
    pub(crate) fn save_earlier(&self, path: &Path, content: &[u8]) -> Result<(), FileError> {
        let copy = self.dir.repo().join(self.place_in_repo(path));
        let newest = fs::read(copy).ok();
        self.save(&[(path, Some(content))])?;
        self.save(&[(path, newest.as_deref())])
    }

    /// Commits a file that trops itself made. `place` is below the root.
    pub fn save_own(&self, place: &Path, content: &[u8], message: &str) -> Result<(), FileError> {
        let repo = self.dir.repo();
        let place = Path::new(&self.root.folder()).join(place);
        let copy = repo.join(&place);
        let _lock = git::lock(self.dir).map_err(io_error(&self.dir.repo_lock()))?;
        make_room(&repo, &place)
            .and_then(|()| write_private(&copy, content))
            .map_err(io_error(&copy))?;
        Ok(Repo::new(repo).commit(&[place], message)?)
    }

    /// `/etc/hosts` is kept in `host1/files/etc/hosts`.
    fn place_in_repo(&self, path: &Path) -> PathBuf {
        let place = Path::new(&self.root.folder()).join("files");
        place.join(place_below_files(path))
    }
}

/// `etc/hosts` for `/etc/hosts`.
pub(crate) fn place_below_files(path: &Path) -> PathBuf {
    let names = path.components().filter_map(|part| match part {
        // Git does not accept this name inside a repository.
        Component::Normal(name) if name.eq_ignore_ascii_case(".git") => Some(OsStr::new("_git")),
        Component::Normal(name) => Some(name),
        _ => None,
    });
    names.collect()
}

impl FoundFile {
    /// The content ID that the file would have, if its content could be read.
    pub(crate) fn content_id(&self) -> Option<String> {
        let content = self.content.as_deref();
        self.hash.clone().or_else(|| content.map(git::blob_id))
    }

    /// The state for a record. It has a content ID if there is content.
    pub fn state_with_blob(&self) -> FileState {
        FileState {
            blob: self
                .content
                .as_deref()
                .map(git::blob_id)
                .or_else(|| self.state.blob.clone()),
            ..self.state.clone()
        }
    }
}

/// The path as the user knows it, without `..`. Links are not followed, so
/// `/etc/hosts` stays the same on macOS, where `/etc` is a link.
pub fn full_path(path: &Path) -> io::Result<PathBuf> {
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

pub(crate) fn read(path: &Path) -> io::Result<(fs::Metadata, Vec<u8>)> {
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    let mut content = Vec::new();
    // One byte more shows that the file is too large.
    file.take(LIMIT + 1).read_to_end(&mut content)?;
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

pub(crate) fn write_private(path: &Path, content: &[u8]) -> io::Result<()> {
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
