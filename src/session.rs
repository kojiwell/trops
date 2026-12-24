//! Starts sessions, and adds records to them.

use jiff::{Timestamp, Unit};

use crate::config::TropsDir;
use crate::mask::mask;
use crate::record::{Actor, Command, Details, RecordId, Session, SessionId};
use crate::root::{Name, Root};
use crate::session_log::{self, Entry, LogError, SessionLog};
use crate::setup::{SetupError, existing_root};
use crate::tags;

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error(transparent)]
    Setup(#[from] SetupError),
    #[error("cannot make a new session ID: {0}")]
    Random(#[from] getrandom::Error),
    #[error(transparent)]
    Log(#[from] LogError),
    #[error("cannot read the tags: {0}")]
    Tags(String),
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
) -> Result<RecordId, SessionError> {
    command.command = mask(&command.command).text;
    append(dir, id, actor, Details::Command(command))
}

/// Where the files of this session are stored.
pub fn root(dir: &TropsDir, id: &SessionId) -> Result<Root, SessionError> {
    let (_, session) = session_log::session(&dir.live_log(id))?;
    let workspace = session.workspace.map(|name| name.parse()).transpose();
    Ok(existing_root(dir, workspace.map_err(SetupError::from)?)?)
}

/// Adds a record with the current time and the tags of the session.
pub fn append(
    dir: &TropsDir,
    id: SessionId,
    actor: Actor,
    details: Details,
) -> Result<RecordId, SessionError> {
    let tags = tags::current(dir, &id).map_err(|error| SessionError::Tags(error.to_string()))?;
    let log = SessionLog::open(dir.live_log(&id), id);
    Ok(log.append(Entry {
        time: now(),
        actor,
        tags,
        details,
    })?)
}

/// The current time. Records show whole seconds.
pub fn now() -> Timestamp {
    let now = Timestamp::now();
    now.round(Unit::Second).unwrap_or(now)
}
