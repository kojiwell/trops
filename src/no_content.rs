//! The directories below which changes are recorded without the content.
//!
//! The list belongs to this host and user, and counts in every workspace. What
//! was recorded earlier stays.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::TropsDir;
use crate::files;
use crate::git;
use crate::secret_files::resolve;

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
    /// Full paths, as the user knows them.
    listed: BTreeSet<String>,
    /// The same ones, and where they really are.
    places: Vec<PathBuf>,
}

impl NoContent {
    pub fn load(dir: &TropsDir) -> Result<Self, NoContentError> {
        let path = dir.no_content();
        let listed: BTreeSet<String> = match fs::read(&path) {
            Ok(json) => serde_json::from_slice(&json)
                .map_err(|source| NoContentError::Broken { path, source })?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => BTreeSet::new(),
            Err(source) => return Err(NoContentError::Io { path, source }),
        };
        let places = listed.iter().map(PathBuf::from).collect();
        Ok(Self { listed, places }.with_real_places())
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

    pub fn listed(&self) -> impl Iterator<Item = &str> {
        self.listed.iter().map(String::as_str)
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
    let is_new = change(dir, |list| list.insert(name.to_owned()))?;
    Ok((path, is_new))
}

/// Takes a directory off the list. It can be gone, or be named by another path.
pub fn remove(dir: &TropsDir, directory: &Path) -> Result<(PathBuf, bool), NoContentError> {
    let path = clean(directory);
    let real = |path: &Path| resolve(path).unwrap_or_else(|_| path.to_owned());
    let place = real(&path);
    let was_there = change(dir, |list| {
        let before = list.len();
        list.retain(|listed| real(Path::new(listed)) != place);
        list.len() < before
    })?;
    Ok((path, was_there))
}

/// Without a `/` at the end.
fn clean(path: &Path) -> PathBuf {
    let full = files::full_path(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_owned());
    full.components().collect()
}

fn change(
    dir: &TropsDir,
    edit: impl FnOnce(&mut BTreeSet<String>) -> bool,
) -> Result<bool, NoContentError> {
    let path = dir.no_content();
    let io = |source| NoContentError::Io {
        path: path.clone(),
        source,
    };
    // Two shells can do this at the same time.
    let _lock = git::lock(dir).map_err(io)?;
    let mut list = NoContent::load(dir)?.listed;
    let is_changed = edit(&mut list);
    if is_changed {
        let json = serde_json::to_vec(&list).expect("it is a list of texts");
        // In one step, because commands read it without the lock.
        let new = path.with_extension("new");
        files::write_private(&new, &json)
            .and_then(|()| fs::rename(&new, &path))
            .map_err(io)?;
    }
    Ok(is_changed)
}
