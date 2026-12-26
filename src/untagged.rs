//! Finds the work of AI tools that `trops log --tag` leaves out, because it has
//! no tag.
//!
//! Only sessions that were started from one with tagged work count. Any other
//! work without a tag has most likely nothing to do with the task.

use std::collections::HashSet;
use std::fmt;

use crate::history::Log;
use crate::record::{Actor, SessionId};
use crate::tags::{self, Changes};
use crate::view::{self, Filter, Row};

/// How many sessions are named.
const NAMED: usize = 3;

/// Rows without any tag. As text, it says how to tag them.
#[derive(Debug)]
pub struct Untagged {
    rows: usize,
    /// The ones with the newest rows first.
    sessions: Vec<SessionId>,
    /// The tags that were asked for.
    tags: Vec<String>,
    /// One of the sessions also has work with another tag, so it must not be
    /// tagged as a whole.
    has_other_tags: bool,
    is_from_elsewhere: bool,
    /// Needed to tag what is from another host.
    is_on: bool,
}

/// What the tags of this filter leave out, and nothing else does.
///
/// `shown` is what was found by the tags. A row that the limit would cut
/// anyway is not counted.
pub fn find<'a>(
    logs: &'a [Log],
    filter: &Filter,
    shown: &[Row<'a>],
    current: Option<&SessionId>,
    is_wanted: impl Fn(&Row) -> bool,
) -> Option<Untagged> {
    if filter.tags.is_empty() {
        return None;
    }
    let started: Vec<(&Log, &SessionId)> = logs
        .iter()
        .filter(|log| matches!(log.records[0].actor, Actor::Ai { .. }))
        .filter_map(|log| Some((log, log.session.parent.as_ref()?)))
        .collect();
    if started.is_empty() {
        return None;
    }
    let changes = Changes::new(logs);
    let ids: HashSet<&SessionId> = started.iter().map(|(_, parent)| *parent).collect();
    let parents = logs.iter().filter(|log| ids.contains(id(log)));
    // The other options choose what is shown, and not what the parent did.
    let with_tag = Filter {
        tags: filter.tags.clone(),
        ..Filter::default()
    };
    let with_tag = view::select_from(parents, &changes, &with_tag).rows;
    let with_tag: HashSet<&SessionId> = with_tag.iter().map(|row| &row.record.id.session).collect();

    let started = started.iter().filter(|(_, by)| with_tag.contains(by));
    let without_tags = Filter {
        tags: Vec::new(),
        limit: None,
        ..filter.clone()
    };
    let mut rows = view::select_from(started.map(|(log, _)| *log), &changes, &without_tags).rows;
    rows.retain(|row| row.tags.is_empty() && is_wanted(row));
    if let Some(limit) = filter.limit {
        let mut all: Vec<_> = shown.iter().chain(&rows).map(|row| row.record).collect();
        all.sort_by(|a, b| view::order(a, b));
        let newest: HashSet<_> = all.iter().rev().take(limit).map(|row| &row.id).collect();
        rows.retain(|row| newest.contains(&row.record.id));
    }

    let mut seen: HashSet<&SessionId> = HashSet::new();
    let ids = rows.iter().rev().map(|row| &row.record.id.session);
    let sessions: Vec<SessionId> = ids.filter(|id| seen.insert(id)).cloned().collect();
    let named = || logs.iter().filter(|log| seen.contains(id(log)));
    let has_other_tags = named().any(|log| {
        let tags = tags::tags_of_all(&changes, &log.records);
        tags.iter().any(|tag| !filter.tags.contains(tag))
    });
    let is_from_elsewhere = named().any(|log| log.is_from_elsewhere);
    (!rows.is_empty()).then(|| Untagged {
        rows: rows.len(),
        tags: filter.tags.clone(),
        has_other_tags,
        is_from_elsewhere,
        is_on: current.is_some(),
        sessions,
    })
}

fn id(log: &Log) -> &SessionId {
    &log.records[0].id.session
}

impl fmt::Display for Untagged {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let (rows, are) = match self.rows {
            1 => ("One row".to_owned(), "is"),
            rows => (format!("{rows} rows"), "are"),
        };
        let sessions = match self.sessions.len() {
            1 => "an AI session that was".to_owned(),
            number => format!("{number} AI sessions that were"),
        };
        let names = self.tags.join(" or ");
        write!(
            f,
            "{rows} without a tag, of {sessions} started from a shell with {names}, {are} not shown"
        )?;
        // Which of several tags is right is not known.
        let tag = match self.tags.as_slice() {
            [tag] => format!("'{tag}'"),
            _ => "<TAG>".to_owned(),
        };
        let (id, which, some) = match self.sessions.as_slice() {
            [session] => (session.to_string(), "that session", "It"),
            sessions => {
                let named: Vec<_> = sessions
                    .iter()
                    .take(NAMED)
                    .map(ToString::to_string)
                    .collect();
                write!(f, ": {}", named.join(", "))?;
                match sessions.len() - named.len() {
                    0 => {}
                    more => write!(f, " and {more} more")?,
                }
                ("<ID>".to_owned(), "one of them", "Some")
            }
        };
        if self.has_other_tags {
            let has = if some == "It" { "has" } else { "have" };
            write!(
                f,
                ". {some} also {has} work with another tag, so tag single records: trops tag --id {id}-<NUMBER> {tag}"
            )?;
        } else {
            write!(f, ". To tag {which}: trops tag --id {id} {tag}")?;
        }
        if self.is_from_elsewhere && !self.is_on {
            write!(f, " (for work of another host, run trops on first)")?;
        }
        Ok(())
    }
}
