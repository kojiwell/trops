//! The AI sessions that a person may want to tag from another terminal.

use std::cmp::Reverse;

use jiff::{SignedDuration, Timestamp};

use crate::config::TropsDir;
use crate::history;
use crate::record::{Actor, Details, SessionId};
use crate::tags::{self, Changes, TagError};

/// trops does not know when an AI has ended. This is about one working day.
const RECENT: SignedDuration = SignedDuration::from_hours(12);

#[derive(Debug)]
pub struct AiSession {
    pub id: SessionId,
    pub tool: String,
    pub started: Timestamp,
    /// The time of its last record.
    pub last: Timestamp,
    /// Where it last ran a command.
    pub cwd: Option<String>,
    pub tags: Vec<String>,
}

/// The AI sessions of this host with recent work, the newest work first.
pub fn ai_sessions(dir: &TropsDir, now: Timestamp) -> Result<Vec<AiSession>, TagError> {
    let mut sessions = Vec::new();
    let logs = history::logs(dir)?;
    let changes = Changes::new(&logs);
    for log in logs.iter().filter(|log| !log.is_from_elsewhere) {
        let first = &log.records[0];
        let Actor::Ai { tool } = &first.actor else {
            continue;
        };
        let last = log.records.iter().map(|record| record.time).max();
        let last = last.unwrap_or(first.time);
        if now.duration_since(last) > RECENT {
            continue;
        }
        let mut newest_first = log.records.iter().rev();
        let cwd = newest_first.find_map(|record| match &record.details {
            Details::Command(command) => Some(command.cwd.clone()),
            _ => None,
        });
        sessions.push(AiSession {
            id: first.id.session.clone(),
            tool: tool.clone(),
            started: first.time,
            last,
            cwd,
            tags: changes.tags_of_next(&first.id.session, &tags::current(dir, &first.id.session)?),
        });
    }
    sessions.sort_by_key(|session| Reverse((session.last, session.started)));
    Ok(sessions)
}
