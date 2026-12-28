//! Which commands changed files that the user does not want to record any more.
//!
//! Only the ID of the command and the path are kept, so that `trops show` can
//! say why such a change is missing. This stays on this host. It is not part of
//! the records, and is never sent.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::TropsDir;
use crate::mask::mask;
use crate::record::RecordId;
use crate::removed::{Removed, RemovedError};

#[derive(Debug, Serialize, Deserialize)]
struct Line {
    /// The command.
    of: RecordId,
    path: String,
}

/// Remembers that the command changed these files.
pub fn remember(dir: &TropsDir, command: &RecordId, files: &[PathBuf]) -> io::Result<()> {
    let mut lines = Vec::new();
    for file in files {
        let path = file.to_string_lossy().into_owned();
        // A word of the line that looks like a password is not written down.
        if mask(&path).count > 0 {
            continue;
        }
        let of = command.clone();
        serde_json::to_writer(&mut lines, &Line { of, path })?;
        lines.push(b'\n');
    }
    if lines.is_empty() {
        return Ok(());
    }
    let place = dir.not_recorded(&command.session);
    let parent = place.parent().expect("it is in the trops directory");
    let mut create = DirBuilder::new();
    create.recursive(true).mode(0o700).create(parent)?;
    let mut options = OpenOptions::new();
    options.create(true).append(true).mode(0o600);
    // At once, because an AI can run several commands at the same time.
    options.open(place)?.write_all(&lines)
}

/// The files that the command changed, and that are still not recorded. Those
/// below its directory `cwd` are named from there.
pub fn changed_by(
    dir: &TropsDir,
    command: &RecordId,
    cwd: &Path,
) -> Result<Vec<String>, RemovedError> {
    let path = dir.not_recorded(&command.session);
    let text = match fs::read(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => return Err(RemovedError::Io { path, source }),
        Ok(text) => text,
    };
    let removed = Removed::load(dir)?;
    // A line that was cut off, for example by a full disk, is left out.
    let lines = text.split(|byte| *byte == b'\n');
    Ok(lines
        .filter_map(|line| serde_json::from_slice::<Line>(line).ok())
        .filter(|line| line.of == *command && removed.contains(Path::new(&line.path)))
        .map(|line| match Path::new(&line.path).strip_prefix(cwd) {
            Ok(name) => name.to_string_lossy().into_owned(),
            Err(_) => line.path,
        })
        .collect())
}
