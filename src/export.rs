//! Writes rows for use in other places: Markdown and JSON.

use std::collections::HashMap;

use jiff::tz::TimeZone;
use serde::Serialize;

use crate::record::{Details, FileChange, Output, Record, RecordId};
use crate::table::{File, clean, differs, has_users, name, needs_hosts, what};
use crate::view::Row;

/// A table for an issue or a document. The times are complete, because it may
/// be read on another day and in another place.
pub fn markdown(rows: &[Row], zone: &TimeZone) -> String {
    let hosts = needs_hosts(rows);
    let users = has_users(rows.iter().map(|row| row.session));
    let actors = users || differs(rows, |row| row.record.actor.clone());
    let tags = differs(rows, |row| row.tags.clone());
    let mut heads = vec!["Time", "Exit", "Command", "Files"];
    if tags {
        heads.insert(1, "Tags");
    }
    if actors {
        heads.insert(1, "By");
    }
    if hosts {
        heads.insert(1, "Host");
    }
    let mut lines = vec![heads.join(" | "), vec!["---"; heads.len()].join(" | ")];
    for row in rows {
        let time = row.record.time.to_zoned_datetime(zone.clone());
        let mut cells = vec![time.strftime("%Y-%m-%d %H:%M %:z").to_string()];
        if hosts {
            cells.push(code(&row.session.host));
        }
        if actors {
            cells.push(code(&clean(&name(&row.record.actor, row.session, users))));
        }
        if tags {
            let tags: Vec<String> = row.tags.iter().map(|tag| code(tag)).collect();
            cells.push(tags.join(" "));
        }
        cells.push(match &row.record.details {
            Details::Command(command) => command.exit.to_string(),
            _ => String::new(),
        });
        cells.push(code(&clean(&what(row))));
        let files = row.files.iter().map(|(_, file)| {
            let file = File::new(file);
            format!("{} {}", code(&file.path), file.about.replace("->", "→"))
        });
        cells.push(files.collect::<Vec<_>>().join("<br>"));
        lines.push(cells.join(" | "));
    }
    lines.iter().map(|line| format!("| {line} |\n")).collect()
}

/// Nothing inside has a meaning in Markdown, so a command cannot mention a
/// person or change the page.
fn code(text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest + 1);
    // The spaces are not shown. They keep the marks apart from the text.
    let space = if longest > 0 { " " } else { "" };
    // A bar ends the cell, even in code.
    let text = text.replace('|', r"\|");
    format!("{fence}{space}{text}{space}{fence}")
}

/// One record on each line, in the format of the logs. A command is followed
/// by the files that it changed and the output that was kept. `diff` and `text`
/// can add what they contain. `also` has the commands that a change was recorded
/// with, apart from that of the record.
pub fn json<E: From<serde_json::Error>>(
    rows: &[Row],
    also: &HashMap<&RecordId, Vec<&RecordId>>,
    diff: impl Fn(&FileChange) -> Result<Option<String>, E>,
    text: impl Fn(&Output) -> Result<Option<String>, E>,
) -> Result<String, E> {
    #[derive(Serialize)]
    struct Line<'a> {
        #[serde(flatten)]
        record: &'a Record,
        host: &'a str,
        workspace: &'a Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        also: Option<&'a Vec<&'a RecordId>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        diff: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    }

    let mut lines = String::new();
    for row in rows {
        let files = row.files.iter().map(|(record, _)| *record);
        let outputs = row.outputs.iter().map(|(record, _)| *record);
        let others = files
            .chain(outputs)
            .filter(|record| record.id != row.record.id);
        for record in std::iter::once(row.record).chain(others) {
            let record = Record {
                tags: row.tags.clone(),
                ..record.clone()
            };
            lines += &serde_json::to_string(&Line {
                record: &record,
                host: &row.session.host,
                workspace: &row.session.workspace,
                also: also.get(&record.id),
                diff: match &record.details {
                    Details::File(file) => diff(file)?,
                    _ => None,
                },
                text: match &record.details {
                    Details::Output(output) => text(output)?,
                    _ => None,
                },
            })?;
            lines.push('\n');
        }
    }
    Ok(lines)
}
