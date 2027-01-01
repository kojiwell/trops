//! Records a file when the user asks for it.

use std::io;
use std::path::{Path, PathBuf};

use crate::changes::{ChangesError, rules_for_one};
use crate::config::TropsDir;
use crate::deletion;
use crate::files::{FileError, Rules, Store, full_path};
use crate::history;
use crate::record::{Change, Details, FileChange, SessionId, Skipped};
use crate::session::{self, SessionError};
use crate::session_log::LogError;

#[derive(Debug, thiserror::Error)]
pub enum AddError {
    #[error("{} does not exist", .0.display())]
    Missing(PathBuf),
    #[error(transparent)]
    Changes(#[from] ChangesError),
    #[error(transparent)]
    File(#[from] FileError),
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error("cannot read the earlier records: {0}")]
    Log(#[from] LogError),
}

/// What was recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Added {
    pub path: PathBuf,
    /// Nothing if the file is still as it was last recorded.
    pub change: Option<Change>,
    pub skipped: Option<Skipped>,
}

/// Compares the file with its last recorded version, and records it if it is
/// different. A file that is gone since then is recorded as deleted. `cwd` is
/// where the user works.
pub fn add(
    dir: &TropsDir,
    session: &SessionId,
    home: Option<&Path>,
    cwd: Option<&Path>,
    path: &Path,
) -> Result<Added, AddError> {
    let rules = rules_for_one(dir, home)?;
    let _recording = deletion::recording(dir).map_err(|source| FileError::Io {
        path: dir.recording_lock(),
        source,
    })?;
    add_with(dir, session, &rules, cwd, path)
}

/// Also for a file that nobody asked for. Then the rules say more. The caller
/// holds `deletion::recording`.
pub fn add_with(
    dir: &TropsDir,
    session: &SessionId,
    rules: &Rules,
    cwd: Option<&Path>,
    path: &Path,
) -> Result<Added, AddError> {
    let root = session::root(dir, session)?;
    let store = Store::new(dir, &root).with_tags_of(session);
    let path = full_path(path).map_err(|source| match source.kind() {
        io::ErrorKind::NotFound => AddError::Missing(path.to_owned()),
        _ => AddError::File(FileError::Io {
            path: path.to_owned(),
            source,
        }),
    })?;
    let before = history::last(dir, &root, &path)?.and_then(|last| last.file.after);
    let now = store.record(&path, rules)?;

    let change = match (&before, &now.state) {
        (None, None) => return Err(AddError::Missing(path)),
        (None, Some(_)) => Change::Added,
        (Some(_), None) => {
            store.save(&[(&path, None)])?;
            Change::Deleted
        }
        (Some(before), Some(now)) if before == now && now.blob.is_some() => {
            return Ok(Added {
                path,
                change: None,
                skipped: None,
            });
        }
        (Some(_), Some(_)) => Change::Modified,
    };
    let details = Details::File(FileChange {
        of: None,
        found: None,
        cwd: cwd.map(|cwd| cwd.to_string_lossy().into_owned()),
        path: path.to_string_lossy().into_owned(),
        change,
        skipped: now.skipped.clone(),
        before,
        after: now.state,
    });
    let actor = session::actor(dir, session)?;
    session::append(dir, session.clone(), actor, details)?;
    Ok(Added {
        path,
        change: Some(change),
        skipped: now.skipped,
    })
}
