//! Records a file when the user asks for it.

use std::io;
use std::path::{Path, PathBuf};

use crate::changes::{ChangesError, rules_for_one};
use crate::config::TropsDir;
use crate::deletion;
use crate::files::{FileError, Rules, Store, full_path};
use crate::history;
use crate::record::{Change, Details, FileChange, SessionId, Skipped};
use crate::recorded_files::RecordedFiles;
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
    /// It is as it was, but trops had stopped looking at it around each command.
    pub looked_at_again: bool,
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
    let added = add_with(dir, session, &rules, cwd, path)?;
    if added.change.is_none() && is_busy(dir, session, &added.path) {
        look_again(dir, session, cwd, &added.path)?;
        return Ok(Added {
            looked_at_again: true,
            ..added
        });
    }
    Ok(added)
}

/// Whether trops does not look at the file around each command any more, because
/// it changes all the time.
fn is_busy(dir: &TropsDir, session: &SessionId, path: &Path) -> bool {
    let list = RecordedFiles::load(dir, session);
    let path = path.to_string_lossy();
    list.is_ok_and(|list| list.files().get(&*path).is_some_and(|file| file.is_busy()))
}

/// Any record with the name of the file starts that again. Nothing changed, so
/// this one only says that the user has added it.
fn look_again(
    dir: &TropsDir,
    session: &SessionId,
    cwd: Option<&Path>,
    path: &Path,
) -> Result<(), AddError> {
    let root = session::root(dir, session)?;
    let last = history::last(dir, &root, path)?;
    let Some((state, skipped)) = last.map(|last| (last.file.after, last.file.skipped)) else {
        return Ok(());
    };
    let details = Details::File(FileChange {
        of: None,
        found: None,
        cwd: cwd.map(|cwd| cwd.to_string_lossy().into_owned()),
        path: path.to_string_lossy().into_owned(),
        change: Change::Added,
        skipped,
        before: state.clone(),
        after: state,
    });
    let actor = session::actor(dir, session)?;
    session::append(dir, session.clone(), actor, details)?;
    Ok(())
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
                looked_at_again: false,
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
        looked_at_again: false,
    })
}
