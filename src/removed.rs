//! The files and directories that the user does not want to record any more.
//!
//! The list belongs to this host and user, and counts in every workspace.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::config::TropsDir;
use crate::files;
use crate::git;
use crate::secret_files::resolve;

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

/// In front of what is recorded, although it is below a directory on the list.
const EXCEPT: char = '!';

/// Full paths, as they are in the records. A directory ends with `/`. Older
/// versions compare each entry with the path of a file, so they only know the
/// files, and ignore the rest.
#[derive(Debug, Default)]
pub struct Removed {
    list: BTreeSet<String>,
    directories: Vec<Directory>,
}

#[derive(Debug)]
struct Directory {
    given: PathBuf,
    /// Where it really is. `/tmp` is a link on macOS.
    real: PathBuf,
    is_recorded: bool,
}

/// What is put on the list, or taken off it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    File(PathBuf),
    Directory(PathBuf),
}

impl Item {
    pub fn path(&self) -> &Path {
        match self {
            Self::File(path) | Self::Directory(path) => path,
        }
    }

    fn entry(&self) -> String {
        let name = self.path().to_string_lossy();
        match self {
            Self::File(_) => name.into_owned(),
            Self::Directory(_) => format!("{}/", name.trim_end_matches('/')),
        }
    }
}

impl Removed {
    pub fn load(dir: &TropsDir) -> Result<Self, RemovedError> {
        let path = dir.removed();
        match fs::read(&path) {
            Ok(json) => serde_json::from_slice(&json)
                .map(Self::new)
                .map_err(|source| RemovedError::Broken { path, source }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(source) => Err(RemovedError::Io { path, source }),
        }
    }

    fn new(list: BTreeSet<String>) -> Self {
        let directories = list.iter().filter_map(|entry| {
            let place = entry.strip_prefix(EXCEPT).unwrap_or(entry);
            let given = Path::new(place.strip_suffix('/')?);
            // Of the root itself, nothing is left without its `/`.
            let given = Path::new("/").join(given);
            Some(Directory {
                real: resolve(&given).unwrap_or_else(|_| given.clone()),
                given,
                is_recorded: entry.starts_with(EXCEPT),
            })
        });
        Self {
            directories: directories.collect(),
            list,
        }
    }

    /// Whether changes of this file are not recorded. The entry that is the
    /// closest one counts.
    pub fn contains(&self, path: &Path) -> bool {
        let name = path.to_string_lossy();
        if self.list.contains(&*name) {
            return true;
        }
        if self.directories.is_empty() || self.list.contains(&format!("{EXCEPT}{name}")) {
            return false;
        }
        let place = place_of(path);
        let around = self.directories.iter().filter(|directory| {
            path.starts_with(&directory.given) || place.starts_with(&directory.real)
        });
        let closest = around.max_by_key(|directory| directory.real.components().count());
        closest.is_some_and(|directory| !directory.is_recorded)
    }

    /// Whether files that are created below this directory are not recorded.
    pub fn covers(&self, directory: &Path) -> bool {
        // Any name does, because only the directories around it count.
        self.contains(&directory.join("\u{0}"))
    }
}

/// The path with the links on the way to it followed, but not the file itself.
/// The end of the way does not have to exist.
pub fn place_of(path: &Path) -> PathBuf {
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => match resolve(parent) {
            Ok(parent) => parent.join(name),
            Err(_) => path.to_owned(),
        },
        _ => path.to_owned(),
    }
}

/// Puts these on the list, or takes them off. Returns for each one whether that
/// changed anything.
pub fn set(dir: &TropsDir, items: &[Item], is_removed: bool) -> Result<Vec<bool>, RemovedError> {
    let path = dir.removed();
    let io = |source| RemovedError::Io {
        path: path.clone(),
        source,
    };
    // Two shells can do this at the same time.
    let _lock = git::lock(dir).map_err(io)?;
    set_with_lock(dir, items, is_removed)
}

/// The caller holds the lock of the repository.
pub(crate) fn set_with_lock(
    dir: &TropsDir,
    items: &[Item],
    is_removed: bool,
) -> Result<Vec<bool>, RemovedError> {
    let path = dir.removed();
    let mut removed = Removed::load(dir)?;
    let mut is_new = Vec::new();
    let before = removed.list.clone();
    for item in items {
        let is_on = |removed: &Removed| match item {
            Item::File(path) => removed.contains(path),
            Item::Directory(path) => removed.covers(path),
        };
        let was_on = is_on(&removed);
        let mut list = removed.list;
        let entry = item.entry();
        let except = format!("{EXCEPT}{entry}");
        if let Item::Directory(_) = item {
            // All below it is the same from now on. The files stay on the list
            // of what is not recorded, because older versions know only them.
            let start = [entry.clone(), except.clone()];
            list.retain(|listed| {
                let is_below = start.iter().any(|start| listed.starts_with(start));
                let is_old_file = !listed.starts_with(EXCEPT) && !listed.ends_with('/');
                !is_below || (is_removed && is_old_file)
            });
        }
        if is_removed {
            list.remove(&except);
            list.insert(entry);
            removed = Removed::new(list);
        } else {
            list.remove(&entry);
            removed = Removed::new(list);
            if is_on(&removed) {
                let mut list = removed.list;
                list.insert(except);
                removed = Removed::new(list);
            }
        }
        is_new.push(was_on != is_removed);
    }
    if removed.list != before {
        let io = |source| RemovedError::Io {
            path: path.clone(),
            source,
        };
        let json = serde_json::to_vec(&removed.list).expect("it is a list of texts");
        // In one step, because commands read it without the lock.
        let new = path.with_extension("new");
        files::write_private(&new, &json)
            .and_then(|()| fs::rename(&new, &path))
            .map_err(io)?;
    }
    Ok(is_new)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn removed(entries: &[&str]) -> Removed {
        Removed::new(entries.iter().map(|entry| (*entry).to_owned()).collect())
    }

    #[test]
    fn the_closest_entry_counts() {
        let list = removed(&["/a/f", "/a/b/", "!/a/b/f", "!/a/b/c/", "/a/b/c/d/"]);
        for (path, expected) in [
            ("/a/f", true),
            ("/a/g", false),
            ("/a/b", true),
            ("/a/b/g", true),
            ("/a/bc", false),
            ("/a/bc/f", false),
            ("/a/b/f", false),
            ("/a/b/c/f", false),
            ("/a/b/c/d/f", true),
        ] {
            assert_eq!(list.contains(Path::new(path)), expected, "{path}");
        }
        assert!(removed(&["/"]).contains(Path::new("/a/f")));
        assert!(!removed(&["/", "!/a/"]).contains(Path::new("/a/f")));
    }
}
