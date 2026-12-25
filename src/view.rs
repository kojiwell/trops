//! Selects what `trops log` shows, and puts it in order.

use std::collections::{HashMap, HashSet};

use jiff::Timestamp;

use crate::command_line::is_small;
use crate::history::Log;
use crate::record::{
    Actor, Details, FileChange, Output, Record, RecordId, Session, SessionId, Tag, Target,
};

/// What to show.
#[derive(Debug, Clone, Default)]
pub struct Filter {
    pub session: Option<SessionId>,
    /// Work with any of them. Without one, all work.
    pub tags: Vec<String>,
    pub host: Option<String>,
    pub by: Option<By>,
    pub since: Option<Timestamp>,
    /// Only the newest ones.
    pub limit: Option<usize>,
    /// Also small commands that worked.
    pub all: bool,
}

/// Who did the work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum By {
    Human,
    Ai,
}

impl By {
    fn is(self, actor: &Actor) -> bool {
        match actor {
            Actor::Human => self == Self::Human,
            Actor::Ai { .. } => self == Self::Ai,
        }
    }
}

/// A command with the files that it changed, or another record of its own.
#[derive(Debug)]
pub struct Row<'a> {
    pub record: &'a Record,
    pub session: &'a Session,
    /// The work was done on another host.
    pub is_from_elsewhere: bool,
    /// Including those that were added afterwards.
    pub tags: Vec<String>,
    pub files: Vec<(&'a Record, &'a FileChange)>,
    /// What was kept of its output.
    pub outputs: Vec<(&'a Record, &'a Output)>,
}

#[derive(Debug, Default)]
pub struct View<'a> {
    pub rows: Vec<Row<'a>>,
    /// How many small commands were left out.
    pub hidden: usize,
    /// How many earlier rows were left out because of the limit.
    pub earlier: usize,
}

/// The matching rows of all logs, the oldest one first.
pub fn select<'a>(logs: &'a [Log], filter: &Filter) -> View<'a> {
    let added = tags_added(logs);
    let mut view = View::default();
    for log in logs {
        let id = &log.records[0].id.session;
        let other_session = filter.session.as_ref().is_some_and(|wanted| wanted != id);
        let other_host = filter
            .host
            .as_ref()
            .is_some_and(|wanted| *wanted != log.session.host);
        if other_session || other_host {
            continue;
        }
        let mut files: HashMap<&RecordId, Vec<(&Record, &FileChange)>> = HashMap::new();
        let numbers: HashSet<&RecordId> = log.records.iter().map(|record| &record.id).collect();
        let mut outputs: HashMap<&RecordId, Vec<(&Record, &Output)>> = HashMap::new();
        for record in &log.records {
            if let Details::Output(output) = &record.details {
                outputs
                    .entry(&output.of)
                    .or_default()
                    .push((record, output));
            }
            if let Details::File(file) = &record.details
                && let Some(of) = &file.of
            {
                files.entry(of).or_default().push((record, file));
            }
        }
        for record in &log.records {
            let files = match &record.details {
                Details::Command(_) => files.remove(&record.id).unwrap_or_default(),
                // Shown with its command, unless that line was lost.
                Details::File(file) => match &file.of {
                    Some(of) if numbers.contains(of) => continue,
                    _ => vec![(record, file)],
                },
                Details::Note(_) => Vec::new(),
                Details::Session(_) | Details::Output(_) | Details::Tag(_) => continue,
            };
            let tags = tags_of(record, &added);
            let is_wanted = |tag: &String| filter.tags.contains(tag);
            if !(filter.tags.is_empty() || tags.iter().any(is_wanted))
                || filter.by.is_some_and(|wanted| !wanted.is(&record.actor))
                || filter.since.is_some_and(|since| record.time < since)
            {
                continue;
            }
            if let Details::Command(command) = &record.details
                && !filter.all
                && files.is_empty()
                // A failure can be a hint, such as a missing directory.
                && command.exit == 0
                && is_small(&command.command)
            {
                view.hidden += 1;
                continue;
            }
            view.rows.push(Row {
                record,
                session: &log.session,
                is_from_elsewhere: log.is_from_elsewhere,
                tags,
                files,
                outputs: outputs.remove(&record.id).unwrap_or_default(),
            });
        }
    }
    // Within a session, the numbers are right even if the clock was changed
    // back, but between sessions there is only the time.
    view.rows.sort_by(|a, b| {
        let (a, b) = (a.record, b.record);
        if a.id.session == b.id.session {
            a.id.number.cmp(&b.id.number)
        } else {
            (a.time, a.id.session.to_string()).cmp(&(b.time, b.id.session.to_string()))
        }
    });
    if let Some(limit) = filter.limit {
        view.earlier = view.rows.len().saturating_sub(limit);
        view.rows.drain(..view.earlier);
    }
    view
}

/// One record of any kind. A command comes with its files.
pub fn find<'a>(logs: &'a [Log], id: &RecordId) -> Option<Row<'a>> {
    let log = logs
        .iter()
        .find(|log| log.records[0].id.session == id.session)?;
    let record = log.records.iter().find(|record| record.id == *id)?;
    let files = log.records.iter().filter_map(|other| match &other.details {
        Details::File(file) if other.id == *id || file.of.as_ref() == Some(id) => {
            Some((other, file))
        }
        _ => None,
    });
    let outputs = log.records.iter().filter_map(|other| match &other.details {
        Details::Output(output) if other.id == *id || output.of == *id => Some((other, output)),
        _ => None,
    });
    Some(Row {
        outputs: outputs.collect(),
        record,
        session: &log.session,
        is_from_elsewhere: log.is_from_elsewhere,
        tags: tags_of(record, &tags_added(logs)),
        files: files.collect(),
    })
}

/// The tags that were added afterwards, for each record and session.
fn tags_added(logs: &[Log]) -> HashMap<&Target, Vec<&Tag>> {
    let mut added: HashMap<&Target, Vec<&Tag>> = HashMap::new();
    for record in logs.iter().flat_map(|log| &log.records) {
        if let Details::Tag(tag) = &record.details {
            added.entry(&tag.of).or_default().push(tag);
        }
    }
    added
}

fn tags_of(record: &Record, added: &HashMap<&Target, Vec<&Tag>>) -> Vec<String> {
    let mut tags = record.tags.clone();
    for target in [
        Target::Record(record.id.clone()),
        Target::Session(record.id.session.clone()),
    ] {
        let added = added.get(&target).into_iter().flatten();
        for tag in added
            .filter(|tag| tag.covers(&record.id))
            .flat_map(|tag| &tag.add)
        {
            if !tags.contains(tag) {
                tags.push(tag.clone());
            }
        }
    }
    tags
}
