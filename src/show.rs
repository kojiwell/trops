//! Shows one record in detail, and compares a file with its recorded copy.

use std::io;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::changes::{ChangesError, secret_files_of};
use crate::config::TropsDir;
use crate::diff;
use crate::files::{self, Found, FoundFile};
use crate::git::{GitError, Repo};
use crate::history::{self, Last};
use crate::record::{Actor, Details, FileChange, FileState, Output, RecordId, Skipped};
use crate::root::Root;
use crate::session_log::LogError;
use crate::table::File;
use crate::view::Row;

#[derive(Debug, thiserror::Error)]
pub enum ShowError {
    #[error("there is no record {0}")]
    NotFound(RecordId),
    #[error("{} was not recorded yet. Use trops add to record it", .0.display())]
    NeverRecorded(PathBuf),
    #[error("{} was deleted when it was last recorded, so there is no copy to compare with", .0.display())]
    Deleted(PathBuf),
    #[error("{} is not a regular file", .0.display())]
    NotAFile(PathBuf),
    #[error("{} was recorded without its content, because it {reason}", path.display())]
    NoCopy { path: PathBuf, reason: Skipped },
    #[error("the content of {} cannot be compared, because it {reason}", path.display())]
    NoContent { path: PathBuf, reason: Skipped },
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Git(#[from] GitError),
    #[error(transparent)]
    Log(#[from] LogError),
    #[error(transparent)]
    Changes(#[from] ChangesError),
}

/// How to show it.
#[derive(Debug, Clone)]
pub struct Style {
    pub zone: TimeZone,
    /// Control characters are made visible.
    pub terminal: bool,
    pub colours: bool,
}

impl Style {
    fn time(&self, time: Timestamp) -> String {
        let time = time.to_zoned_datetime(self.zone.clone());
        time.strftime("%Y-%m-%d %H:%M:%S %:z").to_string()
    }

    fn text(&self, text: &str) -> String {
        if self.terminal {
            let lines: Vec<String> = text.split('\n').map(diff::visible).collect();
            lines.join("\n")
        } else {
            text.to_owned()
        }
    }

    pub(crate) fn diff(&self, diff: &str) -> String {
        if self.terminal {
            diff::for_terminal(diff, self.colours)
        } else {
            diff.to_owned()
        }
    }
}

/// Every field of the record, and what changed in its files.
pub fn record(
    row: &Row,
    repo: &Repo,
    style: &Style,
    with_output: bool,
) -> Result<String, ShowError> {
    let (record, session) = (row.record, row.session);
    let mut fields = vec![
        ("Record", record.id.to_string()),
        ("Time", style.time(record.time)),
        (
            "By",
            match &record.actor {
                Actor::Human => "human".to_owned(),
                Actor::Ai { tool } => format!("AI ({tool})"),
            },
        ),
        ("User", session.user.clone()),
        ("Host", session.host.clone()),
    ];
    let mut add = |name, value: Option<String>| fields.extend(value.map(|value| (name, value)));
    add("Workspace", session.workspace.clone());
    let tags = (!row.tags.is_empty()).then(|| row.tags.join(", "));
    add("Tags", tags);
    match &record.details {
        Details::Session(session) => {
            add("Started", Some("this session".to_owned()));
            add(
                "Started by",
                session.parent.as_ref().map(ToString::to_string),
            );
        }
        Details::Command(command) => {
            add("Directory", Some(command.cwd.clone()));
            add("Command", Some(command.command.clone()));
            add("Exit code", Some(command.exit.to_string()));
            add("Duration", command.ms.map(duration));
            for (_, output) in row.outputs.iter().filter(|_| !with_output) {
                let size = format!("{} bytes. Add --output to see it", output.bytes);
                add("Output", Some(size));
            }
        }
        Details::File(file) => add("Command", file.of.as_ref().map(ToString::to_string)),
        Details::Output(output) => {
            add("Output of", Some(output.of.to_string()));
            add("Size", Some(format!("{} bytes", output.bytes)));
            add("Left out", Some(format!("{} bytes", output.omitted)));
            add("Masked", Some(output.masked.to_string()));
        }
        Details::Note(note) => add("Note", Some(note.text.clone())),
        Details::Tag(tag) => {
            add("Tagged", Some(tag.of.to_string()));
            add("With", Some(tag.add.join(", ")));
        }
    }
    let mut text = String::new();
    for (name, value) in fields {
        // Further lines start below the first one.
        let value = style.text(&value).replace('\n', "\n           ");
        text += &format!("{:<11}{value}\n", format!("{name}:"));
    }
    for (_, file) in &row.files {
        let shown = File::new(file);
        text += &format!("\n{} {}\n", shown.path, shown.about);
        text += &style.diff(&file_diff(file, repo)?);
    }
    for (_, output) in row.outputs.iter().filter(|_| with_output) {
        text += &format!("\nOutput ({} bytes", output.bytes);
        if output.omitted > 0 {
            text += &format!(", {} left out", output.omitted);
        }
        if output.masked > 0 {
            text += &format!(", {} masked", output.masked);
        }
        text += "):\n";
        text += &style.text(&output_text(output, repo)?);
        if !text.ends_with('\n') {
            text.push('\n');
        }
    }
    Ok(text)
}

/// Empty if a content is missing, or if only the owner or the mode changed.
pub fn file_diff(file: &FileChange, repo: &Repo) -> Result<String, ShowError> {
    let content = |state: &Option<FileState>| match state {
        None => Ok(Some(Vec::new())),
        Some(state) => state.blob.as_deref().map(|id| repo.content(id)).transpose(),
    };
    // Also when the version before is not known.
    if file.skipped.is_some() {
        return Ok(String::new());
    }
    Ok(match (content(&file.before)?, content(&file.after)?) {
        (Some(before), Some(after)) => diff::unified(&before, &after),
        _ => String::new(),
    })
}

pub fn output_text(output: &Output, repo: &Repo) -> Result<String, ShowError> {
    let text = repo.content(&output.blob)?;
    Ok(String::from_utf8_lossy(&text).into_owned())
}

fn duration(ms: u64) -> String {
    let seconds = ms / 1000;
    match seconds {
        0 => format!("{ms} ms"),
        1..60 => format!("{seconds}.{} s", ms % 1000 / 100),
        60..3600 => format!("{} min {} s", seconds / 60, seconds % 60),
        _ => format!("{} h {} min", seconds / 3600, seconds / 60 % 60),
    }
}

/// What changed in a file since it was last recorded.
pub fn since_last(
    dir: &TropsDir,
    root: &Root,
    home: Option<&Path>,
    path: &Path,
    style: &Style,
) -> Result<String, ShowError> {
    let io = |source| ShowError::Io {
        path: path.to_owned(),
        source,
    };
    let path = &files::full_path(path).map_err(io)?;
    let Some(Last { time, file }) = history::last(dir, root, path)? else {
        return Err(ShowError::NeverRecorded(path.clone()));
    };
    let Some(before) = file.after else {
        return Err(ShowError::Deleted(path.clone()));
    };
    let no_content = |reason| ShowError::NoContent {
        path: path.clone(),
        reason,
    };
    let name = style.text(&path.to_string_lossy());
    let recorded = style.time(time);
    let now = match files::look(path, &secret_files_of(dir, home)?).map_err(io)? {
        Found::File(file) => file,
        Found::Missing => return Ok(format!("{name} was deleted since {recorded}.\n")),
        Found::NotAFile => return Err(ShowError::NotAFile(path.clone())),
        Found::Unknown => return Err(no_content(Skipped::Unreadable)),
    };

    let mut text = String::new();
    for (what, old, new) in [
        ("Owner", &before.owner, &now.state.owner),
        ("Group", &before.group, &now.state.group),
        ("Mode", &before.mode, &now.state.mode),
    ] {
        if old != new {
            text += &format!("{what}: {old} -> {new}\n");
        }
    }
    match (&before.blob, &now) {
        (
            _,
            FoundFile {
                skipped: Some(skipped),
                ..
            },
        ) => {
            return Err(no_content(*skipped));
        }
        (None, _) => {
            let skipped = file.skipped.unwrap_or(Skipped::Unreadable);
            return Err(ShowError::NoCopy {
                path: path.clone(),
                reason: skipped,
            });
        }
        (Some(blob), now) => {
            let old = Repo::new(dir.repo()).content(blob)?;
            let diff = diff::unified(&old, now.content.as_deref().unwrap_or_default());
            if !diff.is_empty() {
                let names = format!("--- {name} (recorded {recorded})\n+++ {name} (now)\n");
                text += &style.diff(&(names + &diff));
            }
        }
    }
    if text.is_empty() {
        text = format!(
            "{name} has not changed since {recorded}.\nTo see its earlier changes: trops log --diff {name}\n"
        );
    }
    Ok(text)
}
