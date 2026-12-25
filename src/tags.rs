//! The tags of a session, and tags for earlier work.

use std::fs;
use std::io;
use std::path::PathBuf;
use std::str::FromStr;

use crate::config::TropsDir;
use crate::history;
use crate::record::{Actor, Details, SessionId, Tag, Target};
use crate::session::{self, SessionError};
use crate::session_log::{self, LogError};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("not a valid tag: {0:?}. A tag has no spaces and no commas")]
pub struct InvalidTag(String);

/// One tag, such as `app#12`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagName(String);

impl FromStr for TagName {
    type Err = InvalidTag;

    fn from_str(text: &str) -> Result<Self, InvalidTag> {
        let is_separator = |c: char| c.is_whitespace() || c.is_control() || c == ',';
        if text.is_empty() || text.contains(is_separator) {
            Err(InvalidTag(text.to_owned()))
        } else {
            Ok(Self(text.to_owned()))
        }
    }
}

impl From<TagName> for String {
    fn from(tag: TagName) -> Self {
        tag.0
    }
}

#[derive(Debug, thiserror::Error)]
pub enum TagError {
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("cannot understand {}: {source}", path.display())]
    Broken {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error("there is no record or session {0}")]
    NotFound(Target),
    #[error("{0} is from another host. To tag it from here, run trops on first")]
    Elsewhere(Target),
    #[error(transparent)]
    Log(#[from] LogError),
    #[error(transparent)]
    Session(#[from] SessionError),
}

/// The tags for new records of this session.
pub fn current(dir: &TropsDir, session: &SessionId) -> Result<Vec<String>, TagError> {
    let path = dir.tags(session);
    match fs::read(&path) {
        Ok(json) => {
            serde_json::from_slice(&json).map_err(|source| TagError::Broken { path, source })
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(source) => Err(TagError::Io { path, source }),
    }
}

/// Replaces the tags for new records of this session.
pub fn set(dir: &TropsDir, session: &SessionId, tags: Vec<TagName>) -> Result<(), TagError> {
    write(dir, session, &names(tags))
}

pub fn write(dir: &TropsDir, session: &SessionId, tags: &[String]) -> Result<(), TagError> {
    let path = dir.tags(session);
    let json = serde_json::to_vec(tags).expect("a list of texts is always valid JSON");
    // A command that ends right now must not see half a file.
    let new = path.with_extension(format!("{}.new", std::process::id()));
    fs::create_dir_all(dir.tags_state())
        .and_then(|()| fs::write(&new, json))
        .and_then(|()| fs::rename(&new, &path))
        .map_err(|source| TagError::Io { path, source })
}

/// What was tagged by `add_to`.
#[derive(Debug)]
pub struct Tagged {
    /// Who worked in the session that was tagged, or that the record is in.
    pub actor: Actor,
    /// How many records the session had.
    pub records: usize,
}

/// Tags an earlier record or session. Nothing that was written is changed: a
/// new record says what the tags belong to.
///
/// A session can still be in use. The tags are then added to those that are set
/// there, and the new record only covers what the session has up to now. So
/// whoever works in it sees the tags, and can replace them for the next task.
pub fn add_to(
    dir: &TropsDir,
    session: Option<SessionId>,
    target: Target,
    tags: Vec<TagName>,
) -> Result<Tagged, TagError> {
    let owner = match &target {
        Target::Session(id) => id,
        Target::Record(id) => &id.session,
    };
    let logs = history::logs(dir)?;
    let log = logs
        .iter()
        .find(|log| log.records[0].id.session == *owner)
        .filter(|log| match &target {
            Target::Session(_) => true,
            Target::Record(id) => log.records.iter().any(|record| record.id == *id),
        });
    let Some(log) = log else {
        return Err(TagError::NotFound(target));
    };
    // Without a session of its own, the new record goes to the tagged one.
    let (session, actor) = match session {
        Some(session) => {
            let actor = session::actor(dir, &session)?;
            (session, actor)
        }
        // Only the other host writes to that log.
        None if log.is_from_elsewhere => return Err(TagError::Elsewhere(target)),
        None => (owner.clone(), Actor::Human),
    };
    let tagged = Tagged {
        actor: log.records[0].actor.clone(),
        records: log.records.len(),
    };
    let add = names(tags);
    let through = match &target {
        Target::Session(id) if !log.is_from_elsewhere => {
            let mut tags = current(dir, id)?;
            for tag in &add {
                if !tags.contains(tag) {
                    tags.push(tag.clone());
                }
            }
            write(dir, id, &tags)?;
            // Read again only now: a command that ended in the meantime either
            // has the tags already, or is covered.
            let contents = session_log::read(&dir.live_log(id))?;
            contents
                .records
                .into_iter()
                .map(|record| record.id)
                .next_back()
        }
        // What is set on another host cannot be changed from here.
        _ => None,
    };
    let details = Details::Tag(Tag {
        of: target,
        add,
        through,
    });
    session::append(dir, session, actor, details)?;
    Ok(tagged)
}

/// Without repeated ones.
fn names(tags: Vec<TagName>) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for TagName(name) in tags {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}
