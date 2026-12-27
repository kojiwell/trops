//! The directories below which changes are recorded without the content.
//!
//! The list belongs to this host and user, and counts in every workspace. What
//! was recorded earlier stays. The places for temporary files are on it unless
//! the user takes them off.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::TropsDir;
use crate::files;
use crate::git;
use crate::secret_files::resolve;

/// They fill the records, and are rarely needed later. `$TMPDIR` is not one of
/// them, because it can be different in each shell. Not every system has all.
pub const DEFAULTS: [&str; 4] = ["/tmp", "/var/tmp", "/var/folders", "/dev/shm"];

#[derive(Debug, thiserror::Error)]
pub enum NoContentError {
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("cannot understand {}: {source}", path.display())]
    Broken {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error("{} is not a directory", .0.display())]
    NotADirectory(PathBuf),
    #[error("the name of {} cannot be kept, because it is not valid UTF-8", .0.display())]
    NotUtf8(PathBuf),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoContent {
    /// Full paths, as the user knows them. Without the default ones.
    listed: BTreeSet<String>,
    /// The default ones that were not taken off.
    #[serde(skip)]
    defaults: Vec<&'static str>,
    /// The same ones, and where they really are.
    places: Vec<PathBuf>,
}

impl NoContent {
    pub fn load(dir: &TropsDir) -> Result<Self, NoContentError> {
        let listed = read(&dir.no_content())?;
        // A file of its own, because older versions take every entry of the
        // other one for a directory without content.
        let kept = read(&dir.content_kept())?;
        let mut defaults = DEFAULTS.to_vec();
        defaults.retain(|place| !kept.contains(*place));
        let places = listed.iter().map(String::as_str);
        let places = places.chain(defaults.iter().copied());
        let places = places.map(PathBuf::from).collect();
        let list = Self {
            listed,
            defaults,
            places,
        };
        Ok(list.with_real_places())
    }

    /// Adds where the places really are, as far as this user can tell. The
    /// ones that another user found out stay.
    pub fn with_real_places(mut self) -> Self {
        for place in self.places.clone() {
            if let Ok(real) = resolve(&place)
                && !self.places.contains(&real)
            {
                self.places.push(real);
            }
        }
        self
    }

    /// The directories that the user has added.
    pub fn listed(&self) -> impl Iterator<Item = &str> {
        self.listed.iter().map(String::as_str)
    }

    /// The default ones, if this system has them.
    pub fn defaults(&self) -> impl Iterator<Item = &'static str> {
        let defaults = self.defaults.iter().copied();
        defaults.filter(|place| !self.listed.contains(*place) && Path::new(place).is_dir())
    }

    /// Whether the path, or the place that it leads to, is below one of the
    /// directories. The file does not have to exist.
    pub fn covers(&self, path: &Path) -> io::Result<bool> {
        if self.places.is_empty() {
            return Ok(false);
        }
        let given = std::path::absolute(path)?;
        let is_below = |path: &Path| self.places.iter().any(|place| path.starts_with(place));
        Ok(is_below(&given) || is_below(&resolve(&given)?))
    }
}

/// Puts a directory on the list. Returns its full path, and whether it is new
/// there.
pub fn add(dir: &TropsDir, directory: &Path) -> Result<(PathBuf, bool), NoContentError> {
    let path = clean(directory);
    let place = real(&path);
    let is_default = |default: &str| real(Path::new(default)) == place;
    if DEFAULTS.into_iter().any(is_default) {
        let _lock = lock(dir, &dir.content_kept())?;
        let is_new = change(&dir.content_kept(), |kept| {
            let before = kept.len();
            kept.retain(|taken_off| !is_default(taken_off));
            kept.len() < before
        })?;
        return Ok((path, is_new));
    }
    let metadata = fs::metadata(&path).map_err(|source| NoContentError::Io {
        path: path.clone(),
        source,
    })?;
    if !metadata.is_dir() {
        return Err(NoContentError::NotADirectory(path));
    }
    let Some(name) = path.to_str() else {
        return Err(NoContentError::NotUtf8(path));
    };
    let _lock = lock(dir, &dir.no_content())?;
    let is_new = change(&dir.no_content(), |list| list.insert(name.to_owned()))?;
    Ok((path, is_new))
}

/// Takes a directory off the list. It can be gone, or be named by another path.
/// A default one stays off, also after an update.
pub fn remove(dir: &TropsDir, directory: &Path) -> Result<(PathBuf, bool), NoContentError> {
    let path = clean(directory);
    let place = real(&path);
    let _lock = lock(dir, &dir.no_content())?;
    let was_added = change(&dir.no_content(), |list| {
        let before = list.len();
        list.retain(|listed| real(Path::new(listed)) != place);
        list.len() < before
    })?;
    let was_default = change(&dir.content_kept(), |kept| {
        let before = kept.len();
        let same = DEFAULTS.into_iter();
        kept.extend(
            same.filter(|default| real(Path::new(default)) == place)
                .map(str::to_owned),
        );
        kept.len() > before
    })?;
    Ok((path, was_added || was_default))
}

fn real(path: &Path) -> PathBuf {
    resolve(path).unwrap_or_else(|_| path.to_owned())
}

/// Without a `/` at the end.
fn clean(path: &Path) -> PathBuf {
    let full = files::full_path(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_owned());
    full.components().collect()
}

/// Two shells can change the list at the same time.
fn lock(dir: &TropsDir, path: &Path) -> Result<File, NoContentError> {
    git::lock(dir).map_err(|source| NoContentError::Io {
        path: path.to_owned(),
        source,
    })
}

fn read(path: &Path) -> Result<BTreeSet<String>, NoContentError> {
    let path = path.to_owned();
    match fs::read(&path) {
        Ok(json) => {
            serde_json::from_slice(&json).map_err(|source| NoContentError::Broken { path, source })
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(source) => Err(NoContentError::Io { path, source }),
    }
}

/// The caller has the lock.
fn change(
    path: &Path,
    edit: impl FnOnce(&mut BTreeSet<String>) -> bool,
) -> Result<bool, NoContentError> {
    let mut list = read(path)?;
    let is_changed = edit(&mut list);
    if is_changed {
        let json = serde_json::to_vec(&list).expect("it is a list of texts");
        // In one step, because commands read it without the lock.
        let new = path.with_extension("new");
        files::write_private(&new, &json)
            .and_then(|()| fs::rename(&new, path))
            .map_err(|source| NoContentError::Io {
                path: path.to_owned(),
                source,
            })?;
    }
    Ok(is_changed)
}
