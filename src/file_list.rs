//! The files that were recorded, for `trops files`.

use std::collections::HashMap;
use std::path::Path;

use jiff::Timestamp;
use serde::Serialize;

use crate::record::{Change, Record, Skipped};
use crate::removed::Removed;
use crate::table::{self, Style, Times, clean, reason, widest};
use crate::versions;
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

impl Entry<'_> {
    /// Why the list leaves the file out, unless all are asked for. A file whose
    /// content could not be kept for another reason is still there, and that it
    /// changed can matter.
    fn hidden(&self) -> Option<Hidden> {
        // First, so that the number of deleted files is not about temporary ones.
        if self.skipped == Some(Skipped::NoContent) {
            Some(Hidden::NoContent)
        } else if self.change == Change::Deleted {
            Some(Hidden::Deleted)
        } else if self.removed {
            Some(Hidden::Removed)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hidden {
    NoContent,
    Deleted,
    Removed,
}

/// How many files were left out.
#[derive(Debug, Default)]
pub struct LeftOut(Vec<Hidden>);

impl LeftOut {
    /// Takes out the files that only `--all` shows. The one that was named
    /// itself stays.
    pub fn take_from(&mut self, files: &mut Vec<Entry>, named: Option<&Path>) {
        files.retain(|file| match file.hidden() {
            Some(why) if named != Some(Path::new(file.path)) => {
                self.0.push(why);
                false
            }
            _ => true,
        });
    }

    /// Nothing if all files are shown.
    pub fn message(&self) -> Option<String> {
        let reasons = [
            (Hidden::NoContent, "no content"),
            (Hidden::Deleted, "deleted"),
            (Hidden::Removed, "not recorded any more"),
        ];
        let reasons = reasons.map(|(why, name)| {
            let count = self.0.iter().filter(|hidden| **hidden == why).count();
            (count, name)
        });
        let reasons = reasons.iter().filter(|(count, _)| *count > 0);
        match self.0.len() {
            0 => None,
            1 => {
                let names: String = reasons.map(|(_, name)| *name).collect();
                Some(format!(
                    "One file is not shown ({names}). Use --all to see it."
                ))
            }
            all => {
                let parts: Vec<_> = reasons
                    .map(|(count, name)| format!("{count} {name}"))
                    .collect();
                let parts = parts.join(", ");
                Some(format!(
                    "{all} files are not shown ({parts}). Use --all to see them."
                ))
            }
        }
    }
}

/// Each file once, the one that changed last at the end. `below` is a file or
/// a directory.
pub fn list<'a>(rows: &[Row<'a>], below: Option<&Path>, removed: &Removed) -> Vec<Entry<'a>> {
    let mut files: HashMap<&'a str, Vec<versions::Entry<'a>>> = HashMap::new();
    for row in rows {
        for (record, file) in &row.files {
            if below.is_none_or(|below| Path::new(&file.path).starts_with(below)) {
                let entry = versions::Entry::new(record, file, row.session, Some(row.record));
                files.entry(&file.path).or_default().push(entry);
            }
        }
    }
    let order = |record: &Record| {
        let id = &record.id;
        (record.time, id.session.to_string(), id.number)
    };
    let files = files.into_iter().filter_map(|(path, mut changes)| {
        changes.sort_by_key(|entry| order(entry.record));
        // Several commands can have found the same change.
        let changes = versions::join_same_changes(changes);
        let last = changes.last()?;
        let entry = Entry {
            path,
            time: last.record.time,
            changes: changes.len(),
            change: last.file.change,
            skipped: last.file.skipped.clone(),
            host: None,
            workspace: None,
            removed: removed.contains(Path::new(path)),
        };
        Some((order(last.record), entry))
    });
    let mut files: Vec<_> = files.collect();
    files.sort_by(|(a, _), (b, _)| a.cmp(b));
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
