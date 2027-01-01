//! Starts sessions, and adds records to them.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

use jiff::{Timestamp, Unit};

use crate::config::TropsDir;
use crate::git;
use crate::mask::mask;
use crate::passed_on::PassedOn;
use crate::record::{Actor, Command, Details, Note, RecordId, Request, Session, SessionId};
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
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("the note is empty")]
    EmptyNote,
    #[error("cannot read the tags: {0}")]
    Tags(String),
}

/// Starts a session, and creates its log.
///
/// An AI that was started from another session gets the tags that are set
/// there now, and the same workspace. Later changes in one of the two do not
/// reach the other.
pub fn start(
    dir: &TropsDir,
    workspace: Option<Name>,
    actor: Actor,
    parent: Option<&SessionId>,
) -> Result<SessionId, SessionError> {
    let is_ai = matches!(actor, Actor::Ai { .. });
    // A person who opens a shell inside another one starts something new.
    let parent = parent.filter(|_| is_ai);
    let root = match (workspace, parent) {
        (None, Some(parent)) => root(dir, parent)?,
        (workspace, _) => existing_root(dir, workspace)?,
    };
    let tags_error = |error: tags::TagError| SessionError::Tags(error.to_string());
    let tags = match parent {
        Some(parent) => tags::current(dir, parent).map_err(tags_error)?,
        None => Vec::new(),
    };
    create(dir, root, actor, tags, parent.cloned(), None)
}

/// Starts the session of a person whose login with SSH has passed something
/// on. The other session is on another host, so it is not the parent.
pub fn start_after_ssh(dir: &TropsDir, passed_on: PassedOn) -> Result<SessionId, SessionError> {
    let root = existing_root(dir, None)?;
    let tags = tags::names(passed_on.tags);
    let from = Some(passed_on.session);
    create(dir, root, Actor::Human, tags, None, from)
}

fn create(
    dir: &TropsDir,
    root: Root,
    actor: Actor,
    tags: Vec<String>,
    parent: Option<SessionId>,
    ssh_from: Option<SessionId>,
) -> Result<SessionId, SessionError> {
    let id = SessionId::random()?;
    if !tags.is_empty() {
        tags::write(dir, &id, &tags).map_err(|error| SessionError::Tags(error.to_string()))?;
    }
    let session = Session {
        host: root.host.to_string(),
        workspace: root.workspace.map(String::from),
        user: root.user,
        parent,
        ssh_from,
    };
    SessionLog::create(dir.live_log(&id), id.clone(), now(), actor, tags, session)?;
    Ok(id)
}

/// The session that belongs to a session of an AI tool. Started if it is new.
///
/// A hook of such a tool runs anew for every command, and often it only knows
/// the ID that the tool itself uses.
pub fn of_tool(
    dir: &TropsDir,
    workspace: Option<Name>,
    tool: &str,
    tool_session: &str,
    parent: Option<&SessionId>,
) -> Result<SessionId, SessionError> {
    let id = find_or_start(dir, workspace, tool, tool_session, parent)?;
    if let Some(parent) = parent {
        note_started_from(dir, &id, parent);
    }
    Ok(id)
}

fn find_or_start(
    dir: &TropsDir,
    workspace: Option<Name>,
    tool: &str,
    tool_session: &str,
    parent: Option<&SessionId>,
) -> Result<SessionId, SessionError> {
    let path = tool_path(dir, tool, tool_session);
    let io = |source| SessionError::Io {
        path: path.clone(),
        source,
    };
    // A sync can hold the lock for a while, and usually nothing is to be started.
    if let Some(id) = find_of_tool(dir, tool, tool_session)? {
        return Ok(id);
    }
    // Two hooks can run at the same time, but there must be one session.
    let _lock = git::lock(dir).map_err(io)?;
    if let Some(id) = find_of_tool(dir, tool, tool_session)? {
        return Ok(id);
    }
    let actor = Actor::Ai {
        tool: tool.to_owned(),
    };
    let id = start(dir, workspace, actor, parent)?;
    let parent = path.parent().expect("it is in the trops directory");
    fs::create_dir_all(parent)
        .and_then(|()| fs::write(&path, id.to_string()))
        .map_err(io)?;
    Ok(id)
}

/// The same as `of_tool`, but starts nothing.
pub fn find_of_tool(
    dir: &TropsDir,
    tool: &str,
    tool_session: &str,
) -> Result<Option<SessionId>, SessionError> {
    let path = tool_path(dir, tool, tool_session);
    match fs::read_to_string(&path) {
        Ok(id) => {
            let id = id.trim().parse().ok();
            Ok(id.filter(|id| dir.live_log(id).exists()))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(SessionError::Io { path, source }),
    }
}

fn tool_path(dir: &TropsDir, tool: &str, tool_session: &str) -> PathBuf {
    dir.tool_session(&git::blob_id(format!("{tool}\0{tool_session}").as_bytes()))
}

/// Who works in this session.
pub fn actor(dir: &TropsDir, id: &SessionId) -> Result<Actor, SessionError> {
    Ok(session_log::first(&dir.live_log(id))?.0.actor)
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

/// Adds a remark. Also returns how many secrets were masked in it.
pub fn note(
    dir: &TropsDir,
    id: SessionId,
    actor: Actor,
    text: &str,
) -> Result<(RecordId, u64), SessionError> {
    let masked = mask(text.trim());
    if masked.text.is_empty() {
        return Err(SessionError::EmptyNote);
    }
    let details = Details::Note(Note { text: masked.text });
    Ok((append(dir, id, actor, details)?, masked.count))
}

/// Marks where a request of a person begins, in the session of the AI.
pub fn request(
    dir: &TropsDir,
    id: SessionId,
    text: Option<String>,
) -> Result<RecordId, SessionError> {
    append(dir, id, Actor::Human, Details::Request(Request { text }))
}

/// Where the files of this session are stored.
pub fn root(dir: &TropsDir, id: &SessionId) -> Result<Root, SessionError> {
    let (_, session) = session_log::first(&dir.live_log(id))?;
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
    let (log, entry) = new_entry(dir, id, now(), actor, details)?;
    Ok(log.append(entry)?)
}

/// The same for a change that another session has recorded already, with the
/// time from there.
pub(crate) fn append_earlier(
    dir: &TropsDir,
    id: SessionId,
    time: Timestamp,
    actor: Actor,
    details: Details,
) -> Result<RecordId, SessionError> {
    let (log, entry) = new_entry(dir, id, time, actor, details)?;
    Ok(log.append_earlier(entry)?)
}

fn new_entry(
    dir: &TropsDir,
    id: SessionId,
    time: Timestamp,
    actor: Actor,
    details: Details,
) -> Result<(SessionLog, Entry), SessionError> {
    let tags = tags::current(dir, &id).map_err(|error| SessionError::Tags(error.to_string()))?;
    let entry = Entry {
        time,
        actor,
        tags,
        details,
    };
    Ok((SessionLog::open(dir.live_log(&id), id), entry))
}

/// Notes that the session works inside of another one. The log only says where
/// the session of an AI was started first, but it can go on in another shell,
/// and a person can open a shell in a shell. Without the note, more is recorded
/// than needed, so a problem here stops nothing.
pub fn note_started_from(dir: &TropsDir, id: &SessionId, parent: &SessionId) {
    if id == parent || started_from(dir, id).contains(parent) {
        return;
    }
    let path = dir.started_from(id);
    let place = path.parent().expect("it is in the trops directory");
    let mut options = fs::OpenOptions::new();
    options.create(true).append(true).mode(0o600);
    let _ = fs::create_dir_all(place)
        .and_then(|()| options.open(&path))
        .and_then(|mut file| file.write_all(format!("{parent}\n").as_bytes()));
}

/// The sessions that `note_started_from` has noted.
pub(crate) fn started_from(dir: &TropsDir, id: &SessionId) -> Vec<SessionId> {
    let text = fs::read_to_string(dir.started_from(id)).unwrap_or_default();
    text.lines().filter_map(|line| line.parse().ok()).collect()
}

/// The current time. Milliseconds tell what came first in several sessions.
pub fn now() -> Timestamp {
    let now = Timestamp::now();
    now.round(Unit::Millisecond).unwrap_or(now)
}
