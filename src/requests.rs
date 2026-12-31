//! The requests of a person to an AI tool: where each one begins, and what was
//! done for it.
//!
//! A mark in the log of the session says that a request came. All records up to
//! the next mark belong to it.

use std::collections::HashSet;

use jiff::tz::TimeZone;
use serde::Serialize;

use crate::command_line::is_small;
use crate::history::Log;
use crate::mask::mask;
use crate::record::{Details, Record, RecordId, Session};
use crate::table::{Style, Times, clean, differs_in, has_users, label, lines, widest};
use crate::tags::Changes;
use crate::view::{Filter, order};

/// How many characters of the first line are kept. A request that was dictated is
/// often one very long line.
const LONGEST: usize = 200;
/// For a short look at what was done, without opening each record: how many
/// commands and files are named, and how much of each text.
const NAMED: usize = 3;
const SHORT: usize = 150;
/// Around a text that Claude Code knows to be pasted.
const PASTED: &str = "pasted_content";
/// How a message begins that no person has sent: the report of a subagent or of
/// a command in the background, or a message of another session.
const NOT_FROM_A_PERSON: [&str; 4] = [
    "<task-notification",
    "<agent-message",
    "<cross-session-message",
    "<teammate-message",
];

pub fn is_from_a_person(prompt: &str) -> bool {
    let prompt = prompt.trim_start();
    !NOT_FROM_A_PERSON
        .iter()
        .any(|start| prompt.starts_with(start))
}

/// The first line that the person wrote, with its secrets masked. Pasted text is
/// left out. Nothing if it is not clear what the person wrote.
pub fn first_line(prompt: &str) -> Option<String> {
    let typed = without_pasted(prompt);
    // Such as the text that is selected in an editor, which comes first.
    let mut start = typed.trim_start().chars();
    if start.next() == Some('<') && start.next().is_some_and(|c| c.is_ascii_lowercase()) {
        return None;
    }
    // All of it, because a secret can go on in the next line.
    let masked = mask(&typed).text;
    let line = masked
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    Some(cut(line, LONGEST))
}

/// At most this many characters, with a mark if something is missing.
fn cut(text: &str, longest: usize) -> String {
    match text.char_indices().nth(longest) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

fn without_pasted(prompt: &str) -> String {
    let (open, close) = (format!("<{PASTED}"), format!("</{PASTED}"));
    let mut typed = String::new();
    let mut rest = prompt;
    while let Some(start) = rest.find(&open) {
        typed.push_str(&rest[..start]);
        typed.push('\n');
        let pasted = &rest[start + open.len()..];
        // The end repeats the ID, so the pasted text cannot pretend to end.
        let end = pasted.find('>').and_then(|end| {
            let end = format!("{close}{}", &pasted[..=end]);
            Some(pasted.find(&end)? + end.len())
        });
        // Without an end, all that follows can be pasted.
        rest = end.map_or("", |end| &pasted[end..]);
    }
    typed + rest
}

/// One request, with what was done for it.
#[derive(Debug, Clone)]
pub struct Request<'a> {
    pub mark: &'a Record,
    pub session: &'a Session,
    pub is_from_elsewhere: bool,
    /// Those of the mark, and of what was done.
    pub tags: Vec<String>,
    /// The first line, if it was kept.
    pub text: Option<&'a str>,
    /// The last record before the next request.
    pub through: &'a RecordId,
    pub commands: usize,
    pub failed: usize,
    /// How many different files were changed.
    pub files: usize,
    pub notes: usize,
    /// The first ones that are not small.
    first_commands: Vec<&'a str>,
    first_files: Vec<&'a str>,
    last_note: Option<&'a str>,
}

/// The requests in this log, the oldest one first.
fn of_log<'a>(log: &'a Log, changes: &Changes) -> Vec<Request<'a>> {
    let mut requests: Vec<Request> = Vec::new();
    let mut paths = HashSet::new();
    for record in &log.records {
        if let Details::Request(request) = &record.details {
            paths.clear();
            requests.push(Request {
                mark: record,
                session: &log.session,
                is_from_elsewhere: log.is_from_elsewhere,
                tags: Vec::new(),
                text: request.text.as_deref(),
                through: &record.id,
                commands: 0,
                failed: 0,
                files: 0,
                notes: 0,
                first_commands: Vec::new(),
                first_files: Vec::new(),
                last_note: None,
            });
        }
        // What came before the first request belongs to none.
        let Some(request) = requests.last_mut() else {
            continue;
        };
        request.through = &record.id;
        match &record.details {
            Details::Command(command) => {
                request.commands += 1;
                request.failed += usize::from(command.exit != 0);
                if request.first_commands.len() < NAMED && !is_small(&command.command) {
                    request.first_commands.push(&command.command);
                }
            }
            Details::File(file) => {
                if paths.insert(&file.path) && request.first_files.len() < NAMED {
                    request.first_files.push(&file.path);
                }
                request.files = paths.len();
            }
            Details::Note(note) => {
                request.notes += 1;
                request.last_note = Some(&note.text);
            }
            // It has the tags of the one who gave them.
            Details::Session(_) | Details::Tag(_) => continue,
            Details::Request(_) | Details::Output(_) => {}
        }
        for tag in changes.tags_of(record) {
            if !request.tags.contains(&tag) {
                request.tags.push(tag);
            }
        }
    }
    requests
}

/// The matching requests of all logs, the oldest one first, and how many earlier
/// ones were left out because of the limit.
pub fn select<'a>(logs: &'a [Log], filter: &Filter) -> (Vec<Request<'a>>, usize) {
    let changes = Changes::new(logs);
    let wanted = |log: &&Log| {
        let sessions = filter.sessions.as_ref();
        sessions.is_none_or(|wanted| wanted.contains(log.id()))
            && filter
                .host
                .as_ref()
                .is_none_or(|host| *host == log.session.host)
    };
    let mut requests: Vec<Request> = logs
        .iter()
        .filter(wanted)
        .flat_map(|log| of_log(log, &changes))
        .filter(|request| {
            let has_tag = request.tags.iter().any(|tag| filter.tags.contains(tag));
            (filter.tags.is_empty() || has_tag)
                && filter.since.is_none_or(|since| request.mark.time >= since)
        })
        .collect();
    requests.sort_by(|a, b| order(a.mark, b.mark));
    let earlier = requests
        .len()
        .saturating_sub(filter.limit.unwrap_or(usize::MAX));
    requests.drain(..earlier);
    (requests, earlier)
}

/// The request that begins with this mark.
pub fn find<'a>(logs: &'a [Log], mark: &RecordId) -> Option<Request<'a>> {
    let log = logs.iter().find(|log| *log.id() == mark.session)?;
    let mut requests = of_log(log, &Changes::new(logs)).into_iter();
    requests.find(|request| request.mark.id == *mark)
}

impl Request<'_> {
    /// Such as `12` or `12 (1 failed)`.
    pub fn shown_commands(&self) -> String {
        match self.failed {
            0 => self.commands.to_string(),
            failed => format!("{} ({failed} failed)", self.commands),
        }
    }
}

pub fn table(requests: &[Request], style: &Style) -> String {
    let all_times: Vec<_> = requests.iter().map(|request| request.mark.time).collect();
    let times = Times::new(&all_times, style);
    let is_near = requests
        .iter()
        .all(|request| Some(&request.mark.id.session) == style.near.as_ref());
    let hosts = requests.iter().any(|request| request.is_from_elsewhere)
        || differs_in(requests, |request| request.session.host.clone());
    let users = has_users(requests.iter().map(|request| request.session));

    type Show<'s> = &'s dyn Fn(&Request) -> String;
    let mut heads = Vec::new();
    let mut columns: Vec<Vec<String>> = Vec::new();
    let mut add = |head, show: Show| {
        heads.push(head);
        columns.push(requests.iter().map(|r| clean(&show(r))).collect());
    };
    add("TIME", &|request| times.show(request.mark.time));
    add("ID", &|request| match is_near {
        true => request.mark.id.number.to_string(),
        false => request.mark.id.to_string(),
    });
    if hosts {
        add("HOST", &|request| request.session.host.clone());
    }
    if users {
        add("BY", &|request| request.session.user.clone());
    }
    if differs_in(requests, |request| request.tags.clone()) {
        add("TAGS", &|request| request.tags.join(","));
    }
    add("COMMANDS", &|request| request.shown_commands());
    add("FILES", &|request| request.files.to_string());
    add("REQUEST", &|request| label(request.text));
    // The last one can be cut.
    let widths: Vec<usize> = heads
        .iter()
        .zip(&columns)
        .map(|(head, column)| widest(head, column))
        .take(heads.len() - 1)
        .collect();
    let rows: Vec<Vec<String>> = (0..requests.len())
        .map(|row| columns.iter().map(|column| column[row].clone()).collect())
        .collect();
    let nothing_below = vec![String::new(); rows.len()];
    lines(&heads, &rows, &widths, style.width, &nothing_below)
}

/// One request on each line: its mark as in the log, and what was done.
pub fn json(requests: &[Request], zone: &TimeZone) -> Result<String, serde_json::Error> {
    #[derive(Serialize)]
    struct Line<'a> {
        #[serde(flatten)]
        mark: &'a Record,
        host: &'a str,
        workspace: &'a Option<String>,
        /// As people here read it, because the list is made for them.
        local_time: String,
        through: &'a RecordId,
        commands: usize,
        failed: usize,
        files: usize,
        notes: usize,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        first_commands: Vec<String>,
        #[serde(skip_serializing_if = "<[_]>::is_empty")]
        first_files: &'a [&'a str],
        #[serde(skip_serializing_if = "Option::is_none")]
        last_note: Option<String>,
    }

    let mut lines = String::new();
    for request in requests {
        let mark = Record {
            tags: request.tags.clone(),
            ..request.mark.clone()
        };
        let local = mark.time.to_zoned_datetime(zone.clone());
        lines += &serde_json::to_string(&Line {
            mark: &mark,
            host: &request.session.host,
            workspace: &request.session.workspace,
            local_time: local.strftime("%Y-%m-%d %H:%M:%S %:z").to_string(),
            through: request.through,
            commands: request.commands,
            failed: request.failed,
            files: request.files,
            notes: request.notes,
            first_commands: request
                .first_commands
                .iter()
                .map(|line| cut(line, SHORT))
                .collect(),
            first_files: &request.first_files,
            last_note: request.last_note.map(|text| cut(text, SHORT)),
        })?;
        lines.push('\n');
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_line_that_a_person_wrote() {
        let pasted =
            |text| format!("<pasted_content id=\"5346\">\n{text}\n</pasted_content id=\"5346\">");
        for (prompt, line) in [
            ("Fix the port\nand restart it", Some("Fix the port")),
            ("\n\n  ポートを直して \n", Some("ポートを直して")),
            ("/deploy staging", Some("/deploy staging")),
            ("a < b is wrong", Some("a < b is wrong")),
            (
                "login --password hunter2",
                Some("login --password [masked]"),
            ),
            ("", None),
            // The person wrote nothing.
            (&pasted("secret"), None),
            (
                &format!("{}\n\nWhat is this?", pasted("secret")),
                Some("What is this?"),
            ),
            (&format!("Look: {}", pasted("secret")), Some("Look:")),
            (&format!("{0}{0}both", pasted("secret")), Some("both")),
            // It does not end where the pasted text says so, or not at all.
            (
                &format!(
                    "{}ok",
                    pasted("</pasted_content>\nsecret\n<pasted_content id=\"1\">")
                ),
                Some("ok"),
            ),
            ("<pasted_content id=\"1\">\nsecret", None),
            ("<pasted_content id=\"1", None),
            // An editor can add what is selected.
            ("<ide_selection>secret</ide_selection>\nFix it", None),
        ] {
            assert_eq!(first_line(prompt).as_deref(), line, "{prompt:?}");
        }
        let long = "あ".repeat(LONGEST);
        assert_eq!(first_line(&long).unwrap(), long);
        assert_eq!(first_line(&format!("{long}b")).unwrap(), format!("{long}…"));
        // A secret at the place of the cut is masked as a whole before.
        let start = "a".repeat(LONGEST - "a --password hunt".len());
        let line = first_line(&format!("{start} --password hunter2abc and more")).unwrap();
        assert!(!line.contains("hunt"), "{line}");
        assert_eq!(line.chars().count(), LONGEST + 1);
        let key = "-----BEGIN PRIVATE KEY-----\nabcd\n-----END PRIVATE KEY-----";
        assert_eq!(first_line(key).unwrap(), "[masked]");
    }

    #[test]
    fn messages_that_no_person_sent() {
        for start in NOT_FROM_A_PERSON {
            assert!(!is_from_a_person(&format!("\n{start} id=\"1\">\nDone")));
        }
        for prompt in ["", "Done", "What does <task-notification> mean?"] {
            assert!(is_from_a_person(prompt), "{prompt}");
        }
    }
}
