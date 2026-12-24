//! Selects what `trops log` shows, and puts it in order.

use std::collections::{HashMap, HashSet};

use crate::command_line::is_small;
use crate::history::Log;
use crate::record::{Details, FileChange, Record, RecordId, Session, SessionId, Target};

/// What to show.
#[derive(Debug, Clone, Default)]
pub struct Filter {
    pub session: Option<SessionId>,
    /// Also small commands.
    pub all: bool,
}

/// A command with the files that it changed, or another record of its own.
#[derive(Debug)]
pub struct Row<'a> {
    pub record: &'a Record,
    pub session: &'a Session,
    /// Including those that were added afterwards.
    pub tags: Vec<String>,
    pub files: Vec<&'a FileChange>,
}

#[derive(Debug, Default)]
pub struct View<'a> {
    pub rows: Vec<Row<'a>>,
    /// How many small commands were left out.
    pub hidden: usize,
}

/// The matching rows of all logs, the oldest one first.
pub fn select<'a>(logs: &'a [Log], filter: &Filter) -> View<'a> {
    let added = tags_added(logs);
    let mut view = View::default();
    for log in logs {
        let id = &log.records[0].id.session;
        if filter.session.as_ref().is_some_and(|wanted| wanted != id) {
            continue;
        }
        let mut files: HashMap<&RecordId, Vec<&FileChange>> = HashMap::new();
        let numbers: HashSet<&RecordId> = log.records.iter().map(|record| &record.id).collect();
        for record in &log.records {
            if let Details::File(file) = &record.details
                && let Some(of) = &file.of
            {
                files.entry(of).or_default().push(file);
            }
        }
        for record in &log.records {
            let files = match &record.details {
                Details::Command(_) => files.remove(&record.id).unwrap_or_default(),
                // Shown with its command, unless that line was lost.
                Details::File(file) => match &file.of {
                    Some(of) if numbers.contains(of) => continue,
                    _ => vec![file],
                },
                Details::Note(_) => Vec::new(),
                Details::Session(_) | Details::Output(_) | Details::Tag(_) => continue,
            };
            if let Details::Command(command) = &record.details
                && !filter.all
                && files.is_empty()
                && is_small(&command.command)
            {
                view.hidden += 1;
                continue;
            }
            view.rows.push(Row {
                tags: tags_of(record, &added),
                record,
                session: &log.session,
                files,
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
    view
}

/// The tags that were added afterwards, for each record and session.
fn tags_added(logs: &[Log]) -> HashMap<&Target, Vec<&String>> {
    let mut added: HashMap<&Target, Vec<&String>> = HashMap::new();
    for record in logs.iter().flat_map(|log| &log.records) {
        if let Details::Tag(tag) = &record.details {
            added.entry(&tag.of).or_default().extend(&tag.add);
        }
    }
    added
}

fn tags_of(record: &Record, added: &HashMap<&Target, Vec<&String>>) -> Vec<String> {
    let mut tags = record.tags.clone();
    for target in [
        Target::Record(record.id.clone()),
        Target::Session(record.id.session.clone()),
    ] {
        for tag in added.get(&target).into_iter().flatten() {
            if !tags.contains(tag) {
                tags.push((*tag).clone());
            }
        }
    }
    tags
}
