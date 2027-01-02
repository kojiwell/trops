//! Writes rows as a table for the terminal.

use jiff::{Timestamp, ZonedDateTime, tz::TimeZone};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::record::{Actor, Details, FileChange, FileState, Session, SessionId, Skipped};
use crate::view::Row;

/// Between two columns.
const GAP: usize = 2;
/// Without a terminal, longer commands do not make the column wider.
const WIDE: usize = 80;
/// Before a file that is shown below its command.
const INDENT: &str = "  ";
/// A command such as `git switch` can change hundreds of files that it does not
/// name. If there are more of them than this, only some are shown.
const MANY: usize = 10;
const SOME: usize = 5;
/// A column that has to be cut keeps at least this much.
pub(crate) const NARROW: usize = 12;

#[derive(Debug, Clone)]
pub struct Style {
    /// Of the terminal. Nothing is cut without it.
    pub width: Option<usize>,
    pub zone: TimeZone,
    pub now: Timestamp,
    /// The session that `trops show 12` is about. If all rows belong to it,
    /// their numbers are enough.
    pub near: Option<SessionId>,
}

/// Each row in one line, for a list where the user chooses one.
#[derive(Debug)]
pub struct Lines {
    pub head: String,
    /// Up to the command, and the files behind it. Not cut.
    pub rows: Vec<(String, String)>,
    /// What a search should find too, although it is not shown.
    pub more: Vec<String>,
    /// To find the same row again when the records are read once more.
    pub ids: Vec<String>,
}

pub fn lines_to_choose(rows: &[Row], style: &Style) -> Lines {
    let (heads, cells) = first_columns(rows, style);
    let widths: Vec<usize> = heads
        .iter()
        .zip(&cells)
        .map(|(h, c)| widest(h, c))
        .collect();
    let line = |cells: &[&str], last: &str| line(&[cells, &[last]].concat(), &widths);
    let files = |row: &Row| {
        let paths = row.files.iter().map(|(_, file)| clean(&file.path));
        paths.collect::<Vec<_>>().join("  ")
    };
    let head = match rows.iter().any(|row| !row.files.is_empty()) {
        true => "COMMAND AND FILES",
        false => "COMMAND",
    };
    let shown = rows.iter().enumerate().map(|(index, row)| {
        let cells: Vec<&str> = cells.iter().map(|column| column[index].as_str()).collect();
        (line(&cells, &clean(&what(row))), files(row))
    });
    let more = |row: &Row| {
        let (host, who) = (&row.session.host, who(&row.record.actor));
        format!("{}\n{host}\n{who}", row.tags.join("\n"))
    };
    Lines {
        head: line(&heads, head),
        rows: shown.collect(),
        more: rows.iter().map(more).collect(),
        ids: rows.iter().map(|row| row.record.id.to_string()).collect(),
    }
}

/// All columns but the last one, which can hold several lines.
fn first_columns(rows: &[Row], style: &Style) -> (Vec<&'static str>, Vec<Vec<String>>) {
    let all_times: Vec<Timestamp> = rows.iter().map(|row| row.record.time).collect();
    let times = Times::new(&all_times, style);
    let hosts = needs_hosts(rows);
    let users = has_users(rows.iter().map(|row| row.session));
    let actors = users || differs(rows, |row| row.record.actor.clone());
    let tags = differs(rows, |row| row.tags.clone());

    let mut heads = vec!["TIME"];
    let mut cells: Vec<Vec<String>> =
        vec![all_times.iter().map(|time| times.show(*time)).collect()];
    let mut add = |head, show: &dyn Fn(&Row) -> String| {
        let column: Vec<String> = rows.iter().map(|row| clean(&show(row))).collect();
        if column.iter().any(|cell| !cell.is_empty()) {
            heads.push(head);
            cells.push(column);
        }
    };
    let is_near = rows
        .iter()
        .all(|row| Some(&row.record.id.session) == style.near.as_ref());
    add("ID", &|row| {
        let id = &row.record.id;
        if is_near {
            id.number.to_string()
        } else {
            id.to_string()
        }
    });
    if hosts {
        add("HOST", &|row| row.session.host.clone());
    }
    if actors {
        add("BY", &|row| name(&row.record.actor, row.session, users));
    }
    if tags {
        add("TAGS", &|row| row.tags.join(","));
    }
    add("EXIT", &|row| match &row.record.details {
        Details::Command(command) if command.exit != 0 => command.exit.to_string(),
        _ => String::new(),
    });
    (heads, cells)
}

pub fn table(rows: &[Row], style: &Style) -> String {
    let (mut heads, mut cells) = first_columns(rows, style);
    let fixed: usize = heads
        .iter()
        .zip(&cells)
        .map(|(h, c)| widest(h, c) + GAP)
        .sum();
    let commands: Vec<String> = rows.iter().map(|row| clean(&what(row))).collect();
    let shown: Vec<(Vec<File>, usize)> = rows.iter().map(files_to_show).collect();
    let (files, left_out): (Vec<Vec<File>>, Vec<usize>) = shown.into_iter().unzip();
    let has_files = files.iter().any(|files| !files.is_empty());
    let space = style
        .width
        .map(|width| width.saturating_sub(fixed).max(NARROW));
    let file = files.iter().flatten().map(File::width).max().unwrap_or(0);
    // The files are next to the commands if there is enough room for both.
    let is_beside = space.is_none_or(|space| widest("COMMAND", &commands) + GAP + file <= space);
    let file_width = space
        .filter(|_| !is_beside)
        .map(|space| space - INDENT.len());
    let (head, last_head) = match (has_files, is_beside) {
        (false, _) => ("COMMAND", ""),
        (true, true) => ("COMMAND", "FILES"),
        (true, false) => ("COMMAND AND FILES", ""),
    };
    heads.push(head);
    cells.push(commands.iter().map(|c| cut_end(c, space)).collect());

    let widths: Vec<usize> = heads
        .iter()
        .zip(&cells)
        .map(|(head, column)| widest(head, column).min(WIDE.max(space.unwrap_or(0))))
        .collect();
    let mut text = String::new();
    let mut line = |cells: &[&str], last: &str| {
        let mut line = String::new();
        for (cell, width) in cells.iter().zip(&widths) {
            line.push_str(cell);
            let space = width.saturating_sub(cell.width()) + GAP;
            line.extend(std::iter::repeat_n(' ', space));
        }
        line.push_str(last);
        text.push_str(line.trim_end());
        text.push('\n');
    };
    line(&heads, last_head);
    for (index, files) in files.iter().enumerate() {
        let row: Vec<&str> = cells.iter().map(|column| column[index].as_str()).collect();
        let more = left_out[index];
        let more = (more > 0).then(|| {
            let id = &rows[index].record.id;
            let text = format!("and {more} more files: trops show {id}");
            cut_end(&text, file_width)
        });
        let files = files.iter().map(|file| file.show(file_width));
        let mut files = files.chain(more);
        let first = if is_beside { files.next() } else { None };
        line(&row, &first.unwrap_or_default());
        for file in files {
            let below = format!("{INDENT}{file}");
            let mut cells = vec![""; row.len()];
            if is_beside {
                line(&cells, &file);
            } else {
                cells.pop();
                cells.push(&below);
                line(&cells, "");
            }
        }
    }
    text
}

/// Not all of them if there are many that the command does not name. Also how
/// many are left out.
fn files_to_show(row: &Row) -> (Vec<File>, usize) {
    let all = row.files.iter().map(|(_, file)| *file);
    let during = all.clone().filter(|file| file.found.is_some()).count();
    let mut shown = if during > MANY { SOME } else { during };
    let left_out = during - shown;
    let files = all.filter(|file| {
        if file.found.is_none() {
            return true;
        }
        let is_shown = shown > 0;
        shown = shown.saturating_sub(1);
        is_shown
    });
    (files.map(File::new).collect(), left_out)
}

/// A person, or the name of the AI tool.
pub(crate) fn who(actor: &Actor) -> &str {
    match actor {
        Actor::Human => "human",
        Actor::Ai { tool } => tool,
    }
}

/// Whether the rows are from different users, so that they have to be named.
pub(crate) fn has_users<'a>(sessions: impl IntoIterator<Item = &'a Session>) -> bool {
    let mut users = sessions.into_iter().map(|session| &session.user);
    let first = users.next();
    users.any(|user| Some(user) != first)
}

/// Such as `human`. With different users, such as `root` or `some-agent (root)`.
pub(crate) fn name(actor: &Actor, session: &Session, has_users: bool) -> String {
    match actor {
        _ if !has_users => who(actor).to_owned(),
        Actor::Human => session.user.clone(),
        Actor::Ai { tool } => format!("{tool} ({})", session.user),
    }
}

/// The command, or what the record is instead.
pub(crate) fn what(row: &Row) -> String {
    match &row.record.details {
        Details::Command(command) => command.command.clone(),
        Details::Note(note) => format!("(note) {}", note.text),
        Details::File(_) => "(file)".to_owned(),
        Details::Request(request) => label(request.text.as_deref()),
        _ => String::new(),
    }
}

/// A request, also one whose words were not kept.
pub(crate) fn label(request: Option<&str>) -> String {
    match request {
        Some(text) => format!("(request) {text}"),
        None => "(request)".to_owned(),
    }
}

/// How the time is shown. The date is left out if everything is from today.
pub(crate) struct Times {
    zone: TimeZone,
    format: &'static str,
}

impl Times {
    pub fn new(times: &[Timestamp], style: &Style) -> Self {
        let now = style.now.to_zoned_datetime(style.zone.clone());
        let all = |same: fn(&ZonedDateTime, &ZonedDateTime) -> bool| {
            let local = |time: &Timestamp| time.to_zoned_datetime(style.zone.clone());
            times.iter().all(|time| same(&local(time), &now))
        };
        let format = if all(|time, now| time.date() == now.date()) {
            "%H:%M:%S"
        } else if all(|time, now| time.year() == now.year()) {
            "%m-%d %H:%M"
        } else {
            "%Y-%m-%d %H:%M"
        };
        Self {
            zone: style.zone.clone(),
            format,
        }
    }

    pub fn show(&self, time: Timestamp) -> String {
        let time = time.to_zoned_datetime(self.zone.clone());
        time.strftime(self.format).to_string()
    }
}

pub(crate) struct File {
    pub path: String,
    /// Such as `(modified, root:root 0644)`.
    pub about: String,
}

impl File {
    pub fn new(file: &FileChange) -> Self {
        let mut about = file.what();
        if let Some(skipped) = &file.skipped {
            about.push_str(&reason(skipped));
        }
        let who = |state: &FileState| format!("{}:{}", state.owner, state.group);
        let both = |before: Option<String>, after: String| match before {
            Some(before) if before != after => format!("{before} -> {after}"),
            _ => after,
        };
        if let Some(after) = file.after.as_ref().or(file.before.as_ref()) {
            let before = file.before.as_ref();
            about += ", ";
            about += &both(before.map(who), who(after));
            about += " ";
            about += &both(before.map(|state| state.mode.clone()), after.mode.clone());
        }
        Self {
            path: clean(&file.path),
            // The names come from the record too.
            about: clean(&format!("({about})")),
        }
    }

    fn width(&self) -> usize {
        self.path.width() + 1 + self.about.width()
    }

    /// The name of a file is at the end of its path, so that is kept.
    fn show(&self, width: Option<usize>) -> String {
        let path_width = width.map(|width| width.saturating_sub(self.about.width() + 1));
        match path_width {
            Some(path) if path < NARROW => {
                let path = cut_start(&self.path, Some(NARROW));
                cut_end(&format!("{path} {}", self.about), width)
            }
            _ => format!("{} {}", cut_start(&self.path, path_width), self.about),
        }
    }
}

/// Why there is no content, to be added to the change.
pub(crate) fn reason(skipped: &Skipped) -> String {
    let reason = match skipped {
        Skipped::Secret => "secret",
        Skipped::Unreadable => "unreadable",
        Skipped::TooLarge => "too large",
        Skipped::NoContent => "no content",
        Skipped::Binary => "binary",
        Skipped::Other(reason) => &clean(reason),
    };
    format!(", {reason}")
}

/// The cells below each other. The last one has no width.
pub(crate) fn line(cells: &[&str], widths: &[usize]) -> String {
    let mut line = String::new();
    for (cell, width) in cells.iter().zip(widths) {
        line.push_str(cell);
        let space = width.saturating_sub(cell.width()) + GAP;
        line.extend(std::iter::repeat_n(' ', space));
    }
    line + cells[widths.len()]
}

/// A simple table where only the last column can be cut. Below each line comes
/// its text, if there is one.
pub(crate) fn lines(
    heads: &[&str],
    lines: &[Vec<String>],
    widths: &[usize],
    width: Option<usize>,
    texts: &[String],
) -> String {
    let fixed: usize = widths.iter().map(|width| width + GAP).sum();
    let space = width.map(|width| width.saturating_sub(fixed).max(NARROW));
    let show = |cells: &[&str]| {
        let last = cut_end(cells[widths.len()], space);
        let line = line(&[&cells[..widths.len()], &[&last]].concat(), widths);
        line.trim_end().to_owned() + "\n"
    };
    let mut text = show(heads);
    for (cells, below) in lines.iter().zip(texts) {
        let cells: Vec<&str> = cells.iter().map(String::as_str).collect();
        text += &show(&cells);
        if !below.is_empty() {
            text += &format!("\n{below}\n");
        }
    }
    text
}

/// Without the host, work from elsewhere would look as if it was done here.
pub(crate) fn needs_hosts(rows: &[Row]) -> bool {
    rows.iter().any(|row| row.is_from_elsewhere) || differs(rows, |row| row.session.host.clone())
}

pub(crate) fn differs<T: PartialEq>(rows: &[Row], value: impl Fn(&Row) -> T) -> bool {
    differs_in(rows, value)
}

pub(crate) fn differs_in<R, T: PartialEq>(rows: &[R], value: impl Fn(&R) -> T) -> bool {
    let mut values = rows.iter().map(value);
    let first = values.next();
    values.any(|value| Some(value) != first)
}

pub(crate) fn widest(head: &str, cells: &[String]) -> usize {
    let cells = cells.iter().map(|cell| cell.width());
    cells.max().unwrap_or(0).max(head.width())
}

/// One line without control characters. They could change the terminal.
pub(crate) fn clean(text: &str) -> String {
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    let text = lines.join(" ↵ ");
    let replace = |c: char| if c.is_control() { ' ' } else { c };
    text.chars().map(replace).collect()
}

pub(crate) fn cut_end(text: &str, width: Option<usize>) -> String {
    match width {
        Some(width) if text.width() > width => fitting(text.chars(), width - 1) + "…",
        _ => text.to_owned(),
    }
}

pub(crate) fn cut_start(text: &str, width: Option<usize>) -> String {
    match width {
        Some(width) if text.width() > width => {
            let end = fitting(text.chars().rev(), width - 1);
            std::iter::once('…').chain(end.chars().rev()).collect()
        }
        _ => text.to_owned(),
    }
}

/// As many characters as there is room for. Some take the space of two.
fn fitting(text: impl Iterator<Item = char>, width: usize) -> String {
    let mut used = 0;
    text.take_while(|c| {
        used += c.width().unwrap_or(0);
        used <= width
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::Log;
    use crate::view::{Filter, select};

    /// The sample log of the book.
    fn sample(change: impl Fn(String) -> String) -> Log {
        let text = include_str!("../docs/examples/k7m2q9x4.jsonl");
        let lines = text.lines().map(|line| change(line.to_owned()));
        let records: Vec<_> = lines
            .map(|line| serde_json::from_str(&line).unwrap())
            .collect();
        Log::new(records, Vec::new()).unwrap()
    }

    fn show(logs: &[Log], width: Option<usize>, now: &str, near: bool) -> String {
        let style = Style {
            width,
            zone: TimeZone::fixed(jiff::tz::offset(9)),
            now: now.parse().unwrap(),
            near: near.then(|| logs[0].records[0].id.session.clone()),
        };
        table(&select(logs, &Filter::default()).rows, &style)
    }

    const TODAY: &str = "2026-12-24T12:00:00Z";

    #[test]
    fn the_sample_log() {
        let logs = [sample(|line| {
            line.replace(r#""exit":0,"ms":820"#, r#""exit":1,"ms":820"#)
        })];
        assert_eq!(
            show(&logs, None, TODAY, true),
            [
                "TIME      ID  EXIT  COMMAND                               FILES\n",
                "10:02:03  2         sudo vim /etc/hosts                   /etc/hosts (modified, root:root 0644)\n",
                "10:03:10  4   1     some-tool --password [masked] status\n",
            ]
            .concat()
        );
        assert_eq!(
            show(&logs, Some(50), TODAY, true),
            [
                "TIME      ID  EXIT  COMMAND AND FILES\n",
                "10:02:03  2         sudo vim /etc/hosts\n",
                "                      /etc/hosts (modified, root:…\n",
                "10:03:10  4   1     some-tool --password [masked]…\n",
            ]
            .concat()
        );
    }

    #[test]
    fn no_line_is_wider_than_the_terminal() {
        let logs = [sample(|line| {
            line.replace(
                "/etc/hosts",
                "/srv/日本語/a/very/long/way/down/to/日本語の設定.conf",
            )
            .replace("status", "status 日本語日本語日本語\\nnext\\u001b[31mred")
        })];
        for width in 60..160 {
            let table = show(&logs, Some(width), TODAY, false);
            assert!(table.contains("設定.conf") || width < 90, "{table}");
            assert!(!table.contains('\u{1b}'));
            for line in table.lines() {
                assert!(line.width() <= width, "{width}: {line}");
            }
        }
    }

    #[test]
    fn dates_are_added_when_needed() {
        let logs = [sample(|line| line)];
        for (now, time) in [
            (TODAY, "10:02:03  "),
            ("2026-12-24T15:00:00Z", "12-24 10:02  "),
            ("2027-02-01T00:00:00Z", "2026-12-24 10:02  "),
        ] {
            let table = show(&logs, None, now, true);
            assert!(table.lines().nth(1).unwrap().starts_with(time), "{table}");
        }
    }

    #[test]
    fn hosts_and_tags_are_shown_when_they_differ() {
        let other = |line: String| {
            line.replace("k7m2q9x4", "r9t4c2vb")
                .replace("host1", "host2")
        };
        let logs = [
            sample(|line| line),
            sample(|line| other(line).replace("app#12", "app#13")),
        ];
        let table = show(&logs, None, TODAY, true);
        assert!(
            table.starts_with("TIME      ID          HOST   TAGS    COMMAND"),
            "{table}"
        );
        assert!(
            table.contains("10:02:03  r9t4c2vb-2  host2  app#13  sudo vim"),
            "{table}"
        );

        let table = show(&logs[..1], None, TODAY, true);
        assert!(table.starts_with("TIME      ID  COMMAND"), "{table}");
    }

    #[test]
    fn who_did_the_work_is_shown_when_it_differs() {
        let ai = |line: String| {
            line.replace("k7m2q9x4", "r9t4c2vb").replace(
                r#"{"type":"human"}"#,
                r#"{"type":"ai","tool":"some-agent"}"#,
            )
        };
        let logs = [sample(|line| line), sample(ai)];
        let table = show(&logs, None, TODAY, true);
        assert!(
            table.starts_with("TIME      ID          BY          COMMAND"),
            "{table}"
        );
        assert!(table.contains("k7m2q9x4-2  human       sudo"), "{table}");
        assert!(table.contains("r9t4c2vb-2  some-agent  sudo"), "{table}");

        for log in logs.chunks(1) {
            let table = show(log, None, TODAY, true);
            assert!(table.starts_with("TIME      ID  COMMAND"), "{table}");
        }
    }

    #[test]
    fn different_users_are_named() {
        let by = |user: &str, session: &str, actor: &str| {
            sample(|line| {
                line.replace("k7m2q9x4", session)
                    .replace(r#""user":"user1""#, &format!(r#""user":"{user}""#))
                    .replace(r#"{"type":"human"}"#, actor)
            })
        };
        let human = r#"{"type":"human"}"#;
        let ai = r#"{"type":"ai","tool":"some-agent"}"#;
        let logs = [
            by("user1", "k7m2q9x4", human),
            by("root", "r9t4c2vb", human),
            by("root", "p3w8d5nh", ai),
        ];
        let table = show(&logs, None, TODAY, true);
        for row in [
            "TIME      ID          BY                 COMMAND",
            "k7m2q9x4-2  user1              sudo",
            "r9t4c2vb-2  root               sudo",
            "p3w8d5nh-2  some-agent (root)  sudo",
        ] {
            assert!(table.contains(row), "{table}");
        }
        // With one user, only the kind is said.
        let table = show(&logs[1..], None, TODAY, true);
        assert!(table.contains("r9t4c2vb-2  human       sudo"), "{table}");
        assert!(table.contains("p3w8d5nh-2  some-agent  sudo"), "{table}");
    }
}
