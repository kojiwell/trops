//! Finds out whether a hook records the command that trops was called from.
//!
//! `TROPS_SESSION` does not tell. Every program below a shell inherits it, also
//! in a new window of tmux, and it can be set by hand over SSH. So the shell
//! setup leaves the number of its process when it runs, and a program belongs
//! to a line of that shell if it is below it or in the same terminal.

use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use nix::unistd::{Pid, getppid, getsid};

use crate::changes::Key;
use crate::command_line::captured;
use crate::config::TropsDir;
use crate::git;
use crate::hook::ClaudeCode;
use crate::record::SessionId;
use crate::session::SessionError;

/// An AI tool may be stopped without calling its hook after a command.
const KEPT_FOR: Duration = Duration::from_secs(24 * 60 * 60);

/// Enough for any real place in the list of running programs.
const MAX_DEPTH: usize = 100;

/// Notes that the shell setup of this process records its lines. A shell that
/// was opened before an update does not give its number. Then the first process
/// of its terminal has to do.
pub fn mark_shell(dir: &TropsDir, session: &SessionId, shell: Option<i32>) -> io::Result<()> {
    let shell = match shell {
        Some(shell) => shell,
        None => getsid(None)?.as_raw(),
    };
    let path = dir.recording_shell(session);
    if shell_of(&path) == Some(Pid::from_raw(shell)) {
        return Ok(());
    }
    create_parent(&path)?;
    fs::write(&path, shell.to_string())
}

/// The same for the end of a line. Only needed if there was no mark before it.
pub fn mark_shell_once(dir: &TropsDir, session: &SessionId) -> io::Result<()> {
    if dir.recording_shell(session).exists() {
        return Ok(());
    }
    mark_shell(dir, session, None)
}

fn shell_of(path: &Path) -> Option<Pid> {
    let number = fs::read_to_string(path).ok()?.trim().parse().ok()?;
    Some(Pid::from_raw(number)).filter(|pid| pid.as_raw() > 1)
}

/// Whether a hook of a shell or of an AI tool records what runs now, in this
/// session.
pub fn is_hooked(dir: &TropsDir, session: &SessionId) -> Result<bool, SessionError> {
    Ok(
        shell_of(&dir.recording_shell(session)).is_some_and(is_around_us)
        || is_in_a_call(dir, session)
        // For a command in the background, the call has ended already.
        || ClaudeCode::around_us(dir)?.as_ref() == Some(session),
    )
}

/// Whether this program was started from a line of that shell.
fn is_around_us(shell: Pid) -> bool {
    // Fails if the shell has ended.
    let Ok(terminal) = getsid(Some(shell)) else {
        return false;
    };
    // Also finds what goes on in the background after its parent has ended.
    if getsid(None) == Ok(terminal) {
        return true;
    }
    // `sudo` and `trops capture` itself start a program in a new terminal.
    let mut pid = getppid();
    for _ in 0..MAX_DEPTH {
        if pid == shell {
            return true;
        }
        match parent_of(pid) {
            Some(parent) if parent.as_raw() > 1 => pid = parent,
            _ => return false,
        }
    }
    false
}

#[cfg(target_os = "linux")]
fn parent_of(pid: Pid) -> Option<Pid> {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let parent = status.lines().find_map(|line| line.strip_prefix("PPid:"))?;
    Some(Pid::from_raw(parent.trim().parse().ok()?))
}

#[cfg(not(target_os = "linux"))]
fn parent_of(pid: Pid) -> Option<Pid> {
    let mut ps = std::process::Command::new("/bin/ps");
    let output = ps.args(["-o", "ppid=", "-p", &pid.to_string()]).output();
    let parent = String::from_utf8(output.ok()?.stdout).ok()?;
    Some(Pid::from_raw(parent.trim().parse().ok()?))
}

/// Whether the hook of an AI tool was called before a command, and not yet
/// after it.
fn is_in_a_call(dir: &TropsDir, session: &SessionId) -> bool {
    let Ok(entries) = fs::read_dir(dir.before(session)) else {
        return false;
    };
    entries
        .flatten()
        .any(|entry| Key::is_of_a_tool(&entry.file_name()) && is_recent(&entry))
}

fn is_recent(entry: &fs::DirEntry) -> bool {
    let modified = entry.metadata().and_then(|found| found.modified());
    // A time in the future counts as recent.
    modified
        .is_ok_and(|time| time.elapsed().is_ok_and(|age| age < KEPT_FOR) || time.elapsed().is_err())
}

/// Notes that `trops capture` has recorded this command itself. A tool that
/// calls a hook only after a command would record it again.
pub fn note_captured(dir: &TropsDir, session: &SessionId, command: &[String]) -> io::Result<()> {
    let place = dir.captured(session);
    for entry in fs::read_dir(&place).into_iter().flatten().flatten() {
        if !is_recent(&entry) {
            // Another one may be doing the same.
            let _ = fs::remove_file(entry.path());
        }
    }
    let path = place.join(format!("{}-{}", id_of(command), std::process::id()));
    create_parent(&path)?;
    fs::write(path, "")
}

/// Whether `trops capture` has recorded this line itself. Says so once for each
/// record.
pub fn take_captured(dir: &TropsDir, session: &SessionId, line: &str) -> bool {
    let Some(command) = captured(line) else {
        return false;
    };
    let start = format!("{}-", id_of(&command));
    let entries = fs::read_dir(dir.captured(session)).into_iter().flatten();
    entries.flatten().any(|entry| {
        entry.file_name().to_string_lossy().starts_with(&start)
            && is_recent(&entry)
            // Two hooks can run at the same time.
            && fs::remove_file(entry.path()).is_ok()
    })
}

/// Only this is written down, because there may be a password in the command.
fn id_of(command: &[String]) -> String {
    git::blob_id(command.join("\0").as_bytes())
}

fn create_parent(path: &Path) -> io::Result<()> {
    let parent: PathBuf = path.parent().expect("it is in the trops directory").into();
    DirBuilder::new().recursive(true).mode(0o700).create(parent)
}
