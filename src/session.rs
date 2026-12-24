//! Starts sessions, and adds records to them.

use jiff::{Timestamp, Unit};

use crate::config::TropsDir;
use crate::mask::mask;
use crate::record::{Actor, Command, Details, RecordId, Session, SessionId};
use crate::root::Name;
use crate::session_log::{Entry, LogError, SessionLog};
use crate::setup::{SetupError, existing_root};

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error(transparent)]
    Setup(#[from] SetupError),
    #[error("cannot make a new session ID: {0}")]
    Random(#[from] getrandom::Error),
    #[error(transparent)]
    Log(#[from] LogError),
}

/// Starts a session of a person, and creates its log.
pub fn start(dir: &TropsDir, workspace: Option<Name>) -> Result<SessionId, SessionError> {
    let root = existing_root(dir, workspace)?;
    let id = SessionId::random()?;
    let session = Session {
        host: root.host.to_string(),
        workspace: root.workspace.map(String::from),
        user: root.user,
        parent: None,
    };
    SessionLog::create(
        dir.live_log(&id),
        id.clone(),
        now(),
        Actor::Human,
        Vec::new(),
        session,
    )?;
    Ok(id)
}

/// Records a command that has ended.
pub fn record_command(
    dir: &TropsDir,
    id: SessionId,
    actor: Actor,
    mut command: Command,
) -> Result<RecordId, LogError> {
    command.command = mask(&command.command).text;
    SessionLog::open(dir.live_log(&id), id).append(Entry {
        time: now(),
        actor,
        tags: Vec::new(),
        details: Details::Command(command),
    })
}

/// The current time. Records show whole seconds.
pub fn now() -> Timestamp {
    let now = Timestamp::now();
    now.round(Unit::Second).unwrap_or(now)
}
