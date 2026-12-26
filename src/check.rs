//! Compares the recorded files with the ones that are there now, for
//! `trops files --check`. Nothing is written, and `sudo` is not used.

use std::io;
use std::path::Path;

use jiff::Timestamp;
use serde::Serialize;

use crate::files::{self, Found, FoundFile, Rules};
use crate::git;
use crate::record::{FileState, Skipped};
use crate::table::{self, Style, Times, clean, reason, widest};
use crate::versions::{Entry, metadata};

/// How a file differs from its last recorded version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Difference {
    Changed,
    Deleted,
    /// It was recorded as deleted, and is there again.
    Created,
    /// Something else is in its place, such as a directory.
    Replaced,
    /// Nobody can tell whether it changed.
    Unreadable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Content {
    Same,
    Different,
    NotCompared,
}

/// One file that is not as it was recorded, or that cannot be read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding<'a> {
    pub path: &'a str,
    /// Of the last record.
    pub time: Timestamp,
    pub difference: Difference,
    /// Only if there was a file, and there still is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<Content>,
    /// Why the content was not compared.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped: Option<Skipped>,
    /// Why the file cannot be read, if it is not a missing permission.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// As it was recorded.
    pub before: Option<FileState>,
    /// As it is now, as far as this is known.
    pub after: Option<FileState>,
}

#[derive(Debug, Default)]
pub struct Report<'a> {
    /// In the order of the files that were given.
    pub findings: Vec<Finding<'a>>,
    /// How many files were compared without their content.
    pub without_content: usize,
}

impl Report<'_> {
    pub fn unreadable(&self) -> usize {
        let is_unreadable = |finding: &&Finding| finding.difference == Difference::Unreadable;
        self.findings.iter().filter(is_unreadable).count()
    }
}

/// Compares each file with its last record.
pub fn check<'a>(last: &[&Entry<'a>], rules: &Rules) -> Report<'a> {
    let mut report = Report::default();
    for entry in last {
        let path = Path::new(&entry.file.path);
        let (finding, content) = compare(entry, files::look(path, rules), rules);
        let is_unreadable = finding
            .as_ref()
            .is_some_and(|finding| finding.difference == Difference::Unreadable);
        if content == Some(Content::NotCompared) && !is_unreadable {
            report.without_content += 1;
        }
        report.findings.extend(finding);
    }
    report
}

fn compare<'a>(
    entry: &Entry<'a>,
    found: io::Result<Found>,
    rules: &Rules,
) -> (Option<Finding<'a>>, Option<Content>) {
    let path = entry.file.path.as_str();
    let before = entry.file.after.as_ref();
    let finding = |difference| Finding {
        path,
        time: entry.record.time,
        difference,
        content: None,
        skipped: None,
        error: None,
        before: before.cloned(),
        after: None,
    };
    let unreadable = |error: Option<String>| Finding {
        error,
        ..finding(Difference::Unreadable)
    };
    let file = match found {
        Ok(Found::File(file)) => file,
        // The records hold the names as text, so this may be another name.
        Ok(Found::Missing) if before.is_some() && path.contains(char::REPLACEMENT_CHARACTER) => {
            let error = "its name is not valid UTF-8, so it cannot be found".to_owned();
            return (Some(unreadable(Some(error))), None);
        }
        Ok(Found::Missing) => {
            let is_deleted = before.is_some();
            return (is_deleted.then(|| finding(Difference::Deleted)), None);
        }
        Ok(Found::NotAFile) => {
            let is_replaced = before.is_some();
            return (is_replaced.then(|| finding(Difference::Replaced)), None);
        }
        Ok(Found::Unknown) => return (Some(unreadable(None)), None),
        Err(error) => return (Some(unreadable(Some(error.to_string()))), None),
    };

    let after = Some(file.state_with_blob());
    let Some(old) = before else {
        let finding = Finding {
            after,
            ..finding(Difference::Created)
        };
        return (Some(finding), None);
    };
    let content = compare_content(path, old, &file, rules);
    let is_same_state = FileState {
        blob: None,
        ..old.clone()
    } == file.state;
    let difference = match content {
        _ if !is_same_state => Difference::Changed,
        Content::Different => Difference::Changed,
        Content::Same => return (None, Some(content)),
        // The content is known, so it is not enough that the rest is the same.
        Content::NotCompared if old.blob.is_some() && file.skipped == Some(Skipped::Unreadable) => {
            Difference::Unreadable
        }
        Content::NotCompared => return (None, Some(content)),
    };
    let skipped = (content == Content::NotCompared)
        .then(|| file.skipped.or_else(|| entry.file.skipped.clone()))
        .flatten();
    let finding = Finding {
        content: Some(content),
        skipped,
        after,
        ..finding(difference)
    };
    (Some(finding), Some(content))
}

fn compare_content(path: &str, old: &FileState, file: &FoundFile, rules: &Rules) -> Content {
    let Some(old) = &old.blob else {
        return Content::NotCompared;
    };
    let new = match &file.skipped {
        None => file.content.as_deref().map(git::blob_id),
        // A content of this size is never recorded.
        Some(Skipped::TooLarge) => return Content::Different,
        // It is not on the list, so it was read and holds a private key.
        Some(Skipped::Secret)
            if matches!(rules.secret_files.is_listed(Path::new(path)), Ok(false)) =>
        {
            let content = files::read(Path::new(path)).ok();
            content.map(|(_, content)| git::blob_id(&content))
        }
        Some(_) => None,
    };
    match new {
        Some(new) if new == *old => Content::Same,
        Some(_) => Content::Different,
        None => Content::NotCompared,
    }
}

pub fn table(findings: &[Finding], style: &Style) -> String {
    let times: Vec<Timestamp> = findings.iter().map(|finding| finding.time).collect();
    let times = Times::new(&times, style);
    let heads = ["LAST RECORD", "DIFFERENCE", "FILE"];
    let lines: Vec<Vec<String>> = findings
        .iter()
        .map(|finding| {
            let time = times.show(finding.time);
            vec![time, clean(&about(finding)), clean(finding.path)]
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

/// Such as `changed (content, 0644 -> 0600)`.
fn about(finding: &Finding) -> String {
    match finding.difference {
        Difference::Deleted => "deleted".to_owned(),
        Difference::Created => "created".to_owned(),
        Difference::Replaced => "replaced (not a regular file)".to_owned(),
        Difference::Unreadable => match &finding.error {
            Some(error) => format!("unreadable ({error})"),
            None => "unreadable".to_owned(),
        },
        Difference::Changed => {
            let mut parts = Vec::new();
            if finding.content == Some(Content::Different) {
                parts.push("content".to_owned());
            }
            let more = metadata(finding.before.as_ref(), finding.after.as_ref());
            if !more.is_empty() {
                parts.push(more);
            }
            if finding.content == Some(Content::NotCompared) {
                let why = finding.skipped.as_ref().map(reason).unwrap_or_default();
                parts.push(format!(
                    "content not compared{}",
                    why.replacen(", ", ": ", 1)
                ));
            }
            format!("changed ({})", parts.join(", "))
        }
    }
}

/// One file on each line.
pub fn json(findings: &[Finding]) -> Result<String, serde_json::Error> {
    let lines = findings.iter().map(serde_json::to_string);
    let lines: Vec<String> = lines.collect::<Result<_, _>>()?;
    Ok(lines.iter().map(|line| format!("{line}\n")).collect())
}
