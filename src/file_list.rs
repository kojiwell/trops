//! The files that were recorded, for `trops files`.

use std::collections::HashMap;
use std::path::Path;

use jiff::Timestamp;
use serde::Serialize;

use crate::record::{Change, FileChange, Record, Skipped};
use crate::removed::Removed;
use crate::table::{self, Style, Times, clean, reason, widest};
use crate::view::Row;

/// One file with what is known about its changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Entry<'a> {
    pub path: &'a str,
    /// Of the last change.
    pub time: Timestamp,
    /// How many were recorded.
    pub changes: usize,
    /// The last one.
    pub change: Change,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped: Option<Skipped>,
    /// Of the records, if they were asked for by host.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// Its changes are not recorded any more.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub removed: bool,
}

/// Each file once, the one that changed last at the end. `below` is a file or
/// a directory.
pub fn list<'a>(rows: &[Row<'a>], below: Option<&Path>, removed: &Removed) -> Vec<Entry<'a>> {
    let mut changes: Vec<(&'a Record, &'a FileChange)> =
        rows.iter().flat_map(|row| row.files.clone()).collect();
    changes.sort_by_key(|(record, _)| {
        let id = &record.id;
        (record.time, id.session.to_string(), id.number)
    });
    let mut files: HashMap<&str, (usize, Entry)> = HashMap::new();
    for (place, (record, file)) in changes.into_iter().enumerate() {
        if below.is_some_and(|below| !Path::new(&file.path).starts_with(below)) {
            continue;
        }
        let earlier = files.get(file.path.as_str()).map_or(0, |(_, e)| e.changes);
        let entry = Entry {
            path: &file.path,
            time: record.time,
            changes: earlier + 1,
            change: file.change,
            skipped: file.skipped.clone(),
            host: None,
            workspace: None,
            removed: removed.contains(Path::new(&file.path)),
        };
        files.insert(&file.path, (place, entry));
    }
    let mut files: Vec<_> = files.into_values().collect();
    files.sort_by_key(|(place, _)| *place);
    files.into_iter().map(|(_, entry)| entry).collect()
}

pub fn table(files: &[Entry], style: &Style) -> String {
    let times: Vec<Timestamp> = files.iter().map(|file| file.time).collect();
    let times = Times::new(&times, style);
    let heads = ["LAST CHANGE", "CHANGES", "FILE"];
    let lines: Vec<Vec<String>> = files
        .iter()
        .map(|file| {
            let mut about = String::new();
            if file.change == Change::Deleted {
                about += ", deleted";
            }
            if let Some(skipped) = &file.skipped {
                about += &reason(skipped);
            }
            if file.removed {
                about += ", not recorded any more";
            }
            let mut name = clean(file.path);
            if let Some(about) = about.strip_prefix(", ") {
                name += &format!(" ({about})");
            }
            vec![times.show(file.time), file.changes.to_string(), name]
        })
        .collect();
    let widths: Vec<usize> = (0..2)
        .map(|column| {
            let cells: Vec<String> = lines.iter().map(|line| line[column].clone()).collect();
            widest(heads[column], &cells)
        })
        .collect();
    // The paths are complete, so that they can be copied.
    let texts = vec![String::new(); lines.len()];
    table::lines(&heads, &lines, &widths, None, &texts)
}

/// One file on each line.
pub fn json(files: &[Entry]) -> Result<String, serde_json::Error> {
    let lines = files.iter().map(serde_json::to_string);
    let lines: Vec<String> = lines.collect::<Result<_, _>>()?;
    Ok(lines.iter().map(|line| format!("{line}\n")).collect())
}
