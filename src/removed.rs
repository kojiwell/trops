//! The files that the user does not want to record any more.
//!
//! The list belongs to this host and user, and counts in every workspace. What
//! was recorded earlier stays.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::config::TropsDir;
use crate::files;
use crate::git;

#[derive(Debug, thiserror::Error)]
pub enum RemovedError {
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("cannot understand {}: {source}", path.display())]
    Broken {
        path: PathBuf,
        source: serde_json::Error,
    },
}

/// Full paths, as they are in the records.
#[derive(Debug, Default)]
pub struct Removed(BTreeSet<String>);

impl Removed {
    pub fn load(dir: &TropsDir) -> Result<Self, RemovedError> {
        let path = dir.removed();
        match fs::read(&path) {
            Ok(json) => serde_json::from_slice(&json)
                .map(Self)
                .map_err(|source| RemovedError::Broken { path, source }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(source) => Err(RemovedError::Io { path, source }),
        }
    }

    pub fn contains(&self, path: &Path) -> bool {
        self.0.contains(&*path.to_string_lossy())
    }
}

/// Puts the file on the list, or takes it off. Returns whether that changed
/// anything.
pub fn set(dir: &TropsDir, file: &Path, is_removed: bool) -> Result<bool, RemovedError> {
    let path = dir.removed();
    let io = |source| RemovedError::Io {
        path: path.clone(),
        source,
    };
    // Two shells can do this at the same time.
    let _lock = git::lock(dir).map_err(io)?;
    let mut list = Removed::load(dir)?.0;
    let name = file.to_string_lossy().into_owned();
    let is_new = if is_removed {
        list.insert(name)
    } else {
        list.remove(&name)
    };
    if is_new {
        let json = serde_json::to_vec(&list).expect("it is a list of texts");
        // In one step, because commands read it without the lock.
        let new = path.with_extension("new");
        files::write_private(&new, &json)
            .and_then(|()| fs::rename(&new, &path))
            .map_err(io)?;
    }
    Ok(is_new)
}
