//! Shows one record in detail, and compares a file with its recorded copy.

use std::io;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::changes::{ChangesError, rules_for_one};
use crate::config::TropsDir;
use crate::connected;
use crate::diff;
use crate::files::{self, Found};
use crate::git::{GitError, Repo};
use crate::history::Log;
use crate::not_recorded;
use crate::record::{Actor, Change, Details, FileChange, FileState, Output, RecordId, Skipped};
use crate::removed::RemovedError;
use crate::requests;
use crate::root::{Name, Root};
use crate::session_log::LogError;
use crate::table::{File, clean};
use crate::versions::{Entry, History, Version};
use crate::view::Row;

#[derive(Debug, thiserror::Error)]
pub enum ShowError {
    #[error("there is no record {0}")]
    NotFound(RecordId),
    #[error("{} was not recorded yet. Use trops add to record it", .0.display())]
    NeverRecorded(PathBuf),
    #[error("there is no version {version} of {path}. To see its versions: trops log {path}", path = path.display())]
    NoVersion { path: PathBuf, version: String },
    #[error("there is no version {version} of {path} on {host}. To see its versions: trops log {path} --host {host}", path = path.display())]
    NoVersionThere {
        path: PathBuf,
        version: String,
        host: String,
    },
    #[error("{version} is the start of several versions: {choices}")]
    Ambiguous { version: String, choices: String },
    #[error("{} is not a regular file", .0.display())]
    NotAFile(PathBuf),
    #[error("{} was recorded without its content, because it {reason}", path.display())]
    NoCopy { path: PathBuf, reason: Skipped },
    #[error("{} was never recorded on {host}. To record it, run trops add and trops sync there", path.display())]
    NeverRecordedThere { path: PathBuf, host: String },
    #[error("{} was recorded on {host} without its content, because it {reason}", path.display())]
    NoCopyThere {
        path: PathBuf,
        host: String,
        reason: Skipped,
    },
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
    #[error(transparent)]
    Removed(#[from] RemovedError),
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
    pub(crate) fn time(&self, time: Timestamp) -> String {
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
    logs: &[Log],
    row: &Row,
    dir: &TropsDir,
    style: &Style,
    with_output: bool,
) -> Result<String, ShowError> {
    record_with(logs, row, None, dir, style, with_output)
}

/// The same with the output, but what changed is only shown for one file. `file`
/// is its record. The others are named.
pub fn record_of_file(
    logs: &[Log],
    row: &Row,
    file: &RecordId,
    dir: &TropsDir,
    style: &Style,
) -> Result<String, ShowError> {
    record_with(logs, row, Some(file), dir, style, true)
}

fn record_with(
    logs: &[Log],
    row: &Row,
    only: Option<&RecordId>,
    dir: &TropsDir,
    style: &Style,
    with_output: bool,
) -> Result<String, ShowError> {
    let (record, session) = (row.record, row.session);
    let repo = &Repo::new(dir.repo());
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
    let from = session.ssh_from.as_ref();
    add("SSH from", from.map(|from| connected::origin(logs, from)));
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
        Details::File(file) => {
            add("Directory", file.cwd.clone());
            add("Command", file.of.as_ref().map(ToString::to_string));
        }
        Details::Output(output) => {
            add("Output of", Some(output.of.to_string()));
            add("Size", Some(format!("{} bytes", output.bytes)));
            add("Left out", Some(format!("{} bytes", output.omitted)));
            add("Masked", Some(output.masked.to_string()));
        }
        Details::Note(note) => add("Note", Some(note.text.clone())),
        Details::Request(request) => {
            let text = request.text.as_deref().unwrap_or("(text not kept)");
            add("Request", Some(text.to_owned()));
            if let Some(request) = requests::find(logs, &record.id) {
                add("Through", Some(request.through.to_string()));
                add("Commands", Some(request.shown_commands()));
                add("Files", Some(request.files.to_string()));
            }
        }
        Details::Tag(tag) => {
            add("Tagged", Some(tag.of.to_string()));
            add("Through", tag.through.as_ref().map(ToString::to_string));
            add("With", (!tag.add.is_empty()).then(|| tag.add.join(", ")));
            add(
                "Removed",
                (!tag.remove.is_empty()).then(|| tag.remove.join(", ")),
            );
        }
    }
    let mut text = String::new();
    for (name, value) in fields {
        // Further lines start below the first one.
        let value = style.text(&value).replace('\n', "\n           ");
        text += &format!("{:<11}{value}\n", format!("{name}:"));
    }
    if let Details::Command(command) = &record.details {
        let files = not_recorded::changed_by(dir, &record.id, Path::new(&command.cwd))?;
        if !files.is_empty() {
            text.push('\n');
        }
        for file in files {
            text += &format!(
                "{} changed, but is not recorded any more (trops add)\n",
                clean(&file)
            );
        }
    }
    let mut others = String::new();
    for (id, file) in row.files.iter().map(|(record, file)| (&record.id, file)) {
        let shown = File::new(file);
        if only.is_some_and(|only| only != id) {
            others += &format!("{} {}\n", shown.path, shown.about);
            continue;
        }
        text += &format!("\n{} {}\n", shown.path, shown.about);
        text += &style.diff(&file_diff(file, repo)?);
        if let Some(reason) = file.content_not_wanted() {
            text += &format!("The content was not recorded, because the file {reason}.\n");
        }
    }
    if !others.is_empty() {
        let id = &record.id;
        text += &format!("\nOther files of this command. To see them: trops show {id}\n{others}");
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

/// Which versions of a file to compare.
#[derive(Debug, Clone, Copy)]
pub enum Versions<'a> {
    /// The one before the last recorded change, and the file as it is now.
    LastChange,
    Since(&'a str),
    Between(&'a str, &'a str),
}

/// The difference, and what the user should know about it.
#[derive(Debug, Default)]
pub struct Comparison {
    pub text: String,
    pub notes: Vec<String>,
}

/// One side of the comparison.
struct Side {
    label: String,
    /// Nothing if there was no file.
    state: Option<FileState>,
    content: Vec<u8>,
}

/// The version of the file that starts with this text.
fn find<'a>(history: &History<'a>, path: &Path, text: &str) -> Result<Version<'a>, ShowError> {
    history.find(text).map_err(|choices| {
        let (path, version) = (path.to_owned(), text.to_owned());
        if choices.is_empty() {
            ShowError::NoVersion { path, version }
        } else {
            let choices = choices.join(", ");
            ShowError::Ambiguous { version, choices }
        }
    })
}

/// What is in one version of a file.
#[derive(Debug)]
pub struct Content {
    /// Exactly as it was recorded, except on a terminal.
    pub bytes: Vec<u8>,
    /// Which version it is, if the user did not choose one.
    pub notes: Vec<String>,
}

impl Content {
    fn read(dir: &TropsDir, id: &str, notes: Vec<String>, style: &Style) -> Result<Self, GitError> {
        let mut bytes = Repo::new(dir.repo()).content(id)?;
        if style.terminal {
            bytes = style.text(&String::from_utf8_lossy(&bytes)).into_bytes();
        }
        Ok(Self { bytes, notes })
    }
}

/// The content ID of the version that was recorded last, and what to say about
/// it. Otherwise why it has no content.
fn last_version<'a>(
    history: &History<'a>,
    last: &Entry,
    host: Option<&str>,
    style: &Style,
) -> Result<(&'a str, String), Skipped> {
    let found = history.versions().last();
    let Some((found, id)) = found.and_then(|found| Some((found, found.state.blob.as_deref()?)))
    else {
        let mut reasons = history.entries.iter().rev();
        let reason = reasons.find_map(|entry| entry.file.skipped.clone());
        return Err(reason.unwrap_or(Skipped::Unreadable));
    };
    let short = history.short(id);
    let on = |word| {
        host.map(|host| format!(" {word} {host}"))
            .unwrap_or_default()
    };
    let note = if last.file.after.is_none() {
        let time = style.time(last.record.time);
        format!(
            "The file was deleted{} on {time}. This is the last version before that: {short}",
            on("on")
        )
    } else {
        let time = style.time(found.time);
        format!("This is version {short}{}, recorded {time}.", on("of"))
    };
    Ok((id, note))
}

/// Without a version, takes the one that was recorded last.
pub fn content(
    dir: &TropsDir,
    history: &History,
    path: &Path,
    version: Option<&str>,
    style: &Style,
) -> Result<Content, ShowError> {
    let Some(last) = history.entries.last() else {
        return Err(ShowError::NeverRecorded(path.to_owned()));
    };
    let (id, notes) = match version {
        Some(text) => {
            let state = find(history, path, text)?.state;
            (state.blob.as_deref().unwrap_or_default(), Vec::new())
        }
        None => {
            let (id, note) =
                last_version(history, last, None, style).map_err(|reason| ShowError::NoCopy {
                    path: path.to_owned(),
                    reason,
                })?;
            (id, vec![note])
        }
    };
    Ok(Content::read(dir, id, notes, style)?)
}

/// As `content`, for what another host has recorded. Each history belongs to
/// one root of that host.
pub fn content_of_host(
    dir: &TropsDir,
    host: &Name,
    histories: &[(Root, History)],
    path: &Path,
    version: Option<&str>,
    style: &Style,
) -> Result<Content, ShowError> {
    let (root, history, last, others) = recorded_last(histories, host, path)?;
    if let Some(text) = version {
        // A version can be from any of its workspaces.
        let (mut ids, mut choices) = (Vec::new(), Vec::new());
        for (_, history) in histories {
            match history.find(text) {
                Ok(version) => {
                    let id = version.state.blob.as_deref().unwrap_or_default();
                    ids.push(id);
                    choices.push(history.short(id));
                }
                Err(several) => choices.extend(several),
            }
        }
        ids.sort_unstable();
        ids.dedup();
        choices.sort_unstable();
        choices.dedup();
        return match (&ids[..], &choices[..]) {
            ([id], [_]) => Ok(Content::read(dir, id, Vec::new(), style)?),
            ([], []) => Err(ShowError::NoVersionThere {
                path: path.to_owned(),
                version: text.to_owned(),
                host: host.to_string(),
            }),
            _ => Err(ShowError::Ambiguous {
                version: text.to_owned(),
                choices: choices.join(", "),
            }),
        };
    }
    let folder = root.folder();
    let (id, note) = last_version(history, last, Some(&folder), style).map_err(|reason| {
        ShowError::NoCopyThere {
            path: path.to_owned(),
            host: folder.clone(),
            reason,
        }
    })?;
    let mut notes = vec![note];
    if !others.is_empty() {
        let name = style.text(&path.to_string_lossy());
        notes.push(format!(
            "It was also recorded by {}, but not as recently. To see it: trops log {name} --host {host}",
            others.join(", ")
        ));
    }
    Ok(Content::read(dir, id, notes, style)?)
}

/// The history with the newest change, and the names of the other ones that
/// have the file.
fn recorded_last<'h, 'a>(
    histories: &'h [(Root, History<'a>)],
    host: &Name,
    path: &Path,
) -> Result<(&'h Root, &'h History<'a>, &'h Entry<'a>, Vec<String>), ShowError> {
    let mut found: Vec<_> = histories
        .iter()
        .filter_map(|(root, history)| Some((root, history, history.entries.last()?)))
        .collect();
    found.sort_by_key(|(_, _, last)| last.record.time);
    let Some((root, history, last)) = found.pop() else {
        return Err(ShowError::NeverRecordedThere {
            path: path.to_owned(),
            host: host.to_string(),
        });
    };
    let others = found.iter().map(|(root, ..)| root.folder()).collect();
    Ok((root, history, last, others))
}

pub fn compare(
    dir: &TropsDir,
    history: &History,
    home: Option<&Path>,
    path: &Path,
    versions: Versions,
    style: &Style,
) -> Result<Comparison, ShowError> {
    let Some(last) = history.entries.last() else {
        return Err(ShowError::NeverRecorded(path.to_owned()));
    };
    let repo = Repo::new(dir.repo());
    let recorded = |state: Option<&FileState>, label: String| {
        let content = match state {
            None => Vec::new(),
            Some(FileState { blob: None, .. }) => {
                let reason = last.file.skipped.clone().unwrap_or(Skipped::Unreadable);
                let path = path.to_owned();
                return Err(ShowError::NoCopy { path, reason });
            }
            Some(FileState { blob: Some(id), .. }) => repo.content(id)?,
        };
        Ok(Side {
            label,
            state: state.cloned(),
            content,
        })
    };
    let chosen = |text: &str| {
        let version = find(history, path, text)?;
        let id = version.state.blob.as_deref().unwrap_or_default();
        let time = style.time(version.time);
        let when = if version.is_recorded {
            "recorded"
        } else {
            "before"
        };
        let label = format!("{}, {when} {time}", history.short(id));
        recorded(Some(version.state), label)
    };

    let mut notes = Vec::new();
    let (from, to) = match versions {
        Versions::Between(from, to) => (chosen(from)?, chosen(to)?),
        Versions::Since(from) => (chosen(from)?, now(dir, home, path)?),
        Versions::LastChange => {
            let time = style.time(last.record.time);
            let to = now(dir, home, path)?;
            let is_same = |old: &FileState, new: &FileState| {
                // Without a copy, only the rest can be compared.
                let blob = old.blob.clone().or(new.blob.clone());
                FileState {
                    blob,
                    ..old.clone()
                } == *new
            };
            let is_recorded = match (&last.file.after, &to.state) {
                (Some(old), Some(new)) => is_same(old, new),
                (old, new) => old.is_none() && new.is_none(),
            };
            if let Some(reason) = last.file.content_not_wanted() {
                let (path, reason) = (path.to_owned(), reason.clone());
                return Err(ShowError::NoCopy { path, reason });
            }
            let has_content = |state: &Option<FileState>| {
                state.as_ref().is_some_and(|state| state.blob.is_some())
            };
            // With `trops add`, after a record without the content.
            let is_first = last.file.change == Change::Modified
                && last.file.skipped.is_none()
                && !has_content(&last.file.before)
                && has_content(&last.file.after);
            let from = if last.file.change == Change::Added || is_first {
                let known = if is_first { " with its content" } else { "" };
                notes.push(format!(
                    "No earlier version is known{known}, so this compares with the one that was added on {time}."
                ));
                recorded(last.file.after.as_ref(), format!("added {time}"))?
            } else {
                if !is_recorded {
                    notes.push(format!(
                        "The file was changed again after {time}, outside trops. That part is included, but it is not recorded."
                    ));
                }
                let label = match last.file.change {
                    Change::Created => format!("no file before {time}"),
                    _ => format!("before the change on {time}"),
                };
                recorded(last.file.before.as_ref(), label)?
            };
            (from, to)
        }
    };

    let name = style.text(&path.to_string_lossy());
    let mut text = differences(&name, &from, &to, style);
    if text.is_empty() {
        text = format!(
            "{name} is the same in both versions: {} and {}.\n",
            from.label, to.label
        );
        notes.push(format!("To see its history: trops log --diff {name}"));
    }
    Ok(Comparison { text, notes })
}

/// Compares what another host recorded last with the file on this one. Each
/// history belongs to one root of that host.
pub fn compare_with_host(
    dir: &TropsDir,
    host: &Name,
    histories: &[(Root, History)],
    home: Option<&Path>,
    path: &Path,
    style: &Style,
) -> Result<Comparison, ShowError> {
    let (root, _, last, others) = recorded_last(histories, host, path)?;
    let folder = root.folder();
    let time = style.time(last.record.time);
    let content = match &last.file.after {
        None => Vec::new(),
        Some(FileState { blob: Some(id), .. }) => Repo::new(dir.repo()).content(id)?,
        Some(FileState { blob: None, .. }) => {
            return Err(ShowError::NoCopyThere {
                path: path.to_owned(),
                host: folder,
                reason: last.file.skipped.clone().unwrap_or(Skipped::Unreadable),
            });
        }
    };
    let what = match &last.file.after {
        Some(_) => "recorded",
        None => "deleted",
    };
    let from = Side {
        label: format!("{folder}, {what} {time}"),
        state: last.file.after.clone(),
        content,
    };
    let mut to = now(dir, home, path)?;
    to.label = match &to.state {
        Some(_) => "here, now",
        None => "not here",
    }
    .to_owned();

    let name = style.text(&path.to_string_lossy());
    let mut text = differences(&name, &from, &to, style);
    if text.is_empty() {
        text = match &to.state {
            Some(_) => format!("{name} is the same here as on {folder}, recorded {time}.\n"),
            None => format!("{name} is not here, and was deleted on {folder} on {time}.\n"),
        };
    }
    let mut notes = vec![format!(
        "The version of {folder} is from {time}. The file can be different there by now."
    )];
    if !others.is_empty() {
        notes.push(format!(
            "It was also recorded by {}, but not as recently. To see it: trops log --diff {name} --host {host}",
            others.join(", ")
        ));
    }
    Ok(Comparison { text, notes })
}

/// Empty if there are none.
fn differences(name: &str, from: &Side, to: &Side, style: &Style) -> String {
    let mut text = String::new();
    if let (Some(from), Some(to)) = (&from.state, &to.state) {
        for (what, old, new) in [
            ("Owner", &from.owner, &to.owner),
            ("Group", &from.group, &to.group),
            ("Mode", &from.mode, &to.mode),
        ] {
            if old != new {
                text += &format!("{what}: {old} -> {new}\n");
            }
        }
    }
    let diff = diff::unified(&from.content, &to.content);
    let is_there = from.state.is_some() == to.state.is_some();
    if !diff.is_empty() || !is_there {
        let names = format!("--- {name} ({})\n+++ {name} ({})\n", from.label, to.label);
        text += &style.diff(&(names + &diff));
    }
    text
}

/// The file as it is now.
fn now(dir: &TropsDir, home: Option<&Path>, path: &Path) -> Result<Side, ShowError> {
    let io = |source| ShowError::Io {
        path: path.to_owned(),
        source,
    };
    let no_content = |reason| ShowError::NoContent {
        path: path.to_owned(),
        reason,
    };
    let file = match files::look(path, &rules_for_one(dir, home)?).map_err(io)? {
        Found::File(file) => file,
        Found::Missing => {
            return Ok(Side {
                label: "now, deleted".to_owned(),
                state: None,
                content: Vec::new(),
            });
        }
        Found::NotAFile => return Err(ShowError::NotAFile(path.to_owned())),
        Found::Unknown => return Err(no_content(Skipped::Unreadable)),
    };
    if let Some(skipped) = file.skipped {
        return Err(no_content(skipped));
    }
    Ok(Side {
        label: "now".to_owned(),
        state: Some(file.state_with_blob()),
        content: file.content.unwrap_or_default(),
    })
}
