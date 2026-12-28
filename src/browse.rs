//! `trops log -i`: choose a record in the list, and see its details.

use std::io;

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::diff::visible;
use crate::passed_on::changes_direction;
use crate::table::{Lines, NARROW, cut_start};
use crate::terminal::{Event, Key, Terminal, end_by};

const LIST_KEYS: &str = "↑↓ choose   Enter details   / search   q quit";
const DETAILS_KEYS: &str = "↑↓ scroll   q back";
const REVERSE: &str = "\x1b[7m";
const PLAIN: &str = "\x1b[0m";
/// The colours that `diff::for_terminal` gives to a whole line.
const COLOURS: [&str; 3] = ["\x1b[31m", "\x1b[32m", "\x1b[36m"];
const TAB: usize = 8;

/// Shows the list until the user leaves it. `details` is asked only for a row
/// that the user opens.
///
/// A signal such as that of Ctrl-C ends the program, with the terminal as before.
pub fn browse(
    lines: Lines,
    from_first: bool,
    colours: bool,
    details: impl Fn(usize) -> String,
) -> io::Result<()> {
    let mut terminal = Terminal::new()?;
    let mut list = List::new(lines, from_first);
    let mut open: Option<Details> = None;
    loop {
        let (width, height) = terminal.size();
        let lines = match &mut open {
            Some(details) => details.draw(width, height),
            None => list.draw(width, height, colours),
        };
        terminal.draw(&lines)?;
        let key = match terminal.wait_for_event()? {
            Event::Key(key) => key,
            Event::Redraw => continue,
            Event::Signal(signal) => end_by(signal),
        };
        match &mut open {
            Some(details) => {
                if details.press(key) {
                    open = None;
                }
            }
            None => match list.press(key) {
                Pressed::Stay => {}
                Pressed::Open(row) => open = Some(Details::new(details(row))),
                Pressed::Quit => return Ok(()),
            },
        }
    }
}

enum Pressed {
    Stay,
    Open(usize),
    Quit,
}

struct List {
    lines: Lines,
    /// For the search, in small letters. Made when it is used first.
    texts: Vec<String>,
    search: String,
    is_typing: bool,
    /// The rows that fit the search.
    found: Vec<usize>,
    /// The row that the user has chosen. The search may leave it out.
    chosen: usize,
    /// Which of `found` is marked.
    place: usize,
    /// Which of `found` is the first one on the screen.
    top: usize,
    /// How many rows were on the screen.
    page: usize,
}

impl List {
    fn new(lines: Lines, from_first: bool) -> Self {
        let last = lines.rows.len().saturating_sub(1);
        let chosen = if from_first { 0 } else { last };
        Self {
            texts: Vec::new(),
            search: String::new(),
            is_typing: false,
            found: (0..lines.rows.len()).collect(),
            chosen,
            place: chosen,
            top: 0,
            page: 1,
            lines,
        }
    }

    fn press(&mut self, key: Key) -> Pressed {
        if self.is_typing {
            match key {
                Key::Char(c) => self.change_search(|search| search.push(c)),
                Key::Backspace if self.search.is_empty() => self.is_typing = false,
                Key::Backspace => self.change_search(|search| {
                    search.pop();
                }),
                Key::Ctrl('u') => self.change_search(String::clear),
                Key::Esc => self.end_search(),
                Key::Enter => {
                    self.is_typing = false;
                    self.go_to(self.place);
                }
                key => self.go(key),
            }
            return Pressed::Stay;
        }
        match key {
            Key::Char('q') => return Pressed::Quit,
            Key::Char('/') => self.is_typing = true,
            Key::Esc => self.end_search(),
            Key::Enter if !self.found.is_empty() => {
                self.go_to(self.place);
                return Pressed::Open(self.chosen);
            }
            key => self.go(key),
        }
        Pressed::Stay
    }

    fn go(&mut self, key: Key) {
        let page = self.page.saturating_sub(1).max(1);
        let is_letter = !self.is_typing;
        self.go_to(match key {
            Key::Up => self.place.saturating_sub(1),
            Key::Down => self.place + 1,
            Key::Char('k') if is_letter => self.place.saturating_sub(1),
            Key::Char('j') if is_letter => self.place + 1,
            Key::PageUp => self.place.saturating_sub(page),
            Key::PageDown => self.place + page,
            Key::Home => 0,
            Key::End => usize::MAX,
            Key::Char('g') if is_letter => 0,
            Key::Char('G') if is_letter => usize::MAX,
            _ => return,
        });
    }

    fn go_to(&mut self, place: usize) {
        self.place = place.min(self.found.len().saturating_sub(1));
        if let Some(row) = self.found.get(self.place) {
            self.chosen = *row;
        }
    }

    fn end_search(&mut self) {
        self.is_typing = false;
        self.change_search(String::clear);
    }

    fn change_search(&mut self, change: impl Fn(&mut String)) {
        change(&mut self.search);
        if self.texts.is_empty() {
            let rows = self.lines.rows.iter().zip(&self.lines.more);
            let text = |((row, files), more): (&(String, String), &String)| {
                format!("{row}  {files}\n{more}").to_lowercase()
            };
            self.texts = rows.map(text).collect();
        }
        let wanted = self.search.to_lowercase();
        let rows = self.texts.iter().enumerate();
        let fits = |(row, text): (usize, &String)| text.contains(&wanted).then_some(row);
        self.found = rows.filter_map(fits).collect();
        // The chosen one, or the one before it.
        let until = self.found.partition_point(|row| *row <= self.chosen);
        self.place = until.saturating_sub(1);
    }

    fn draw(&mut self, width: usize, height: usize, colours: bool) -> Vec<String> {
        let rows = rows_between(height, true);
        self.page = rows;
        // The marked row is always on the screen, and no space is wasted.
        self.top = self.top.min(self.found.len().saturating_sub(rows));
        self.top = self.top.min(self.place);
        self.top = self.top.max((self.place + 1).saturating_sub(rows));

        let mut lines = Vec::new();
        if height > 2 {
            lines.push(fit(&format!("  {}", self.lines.head), width));
        }
        let shown = self.found.iter().enumerate().skip(self.top).take(rows);
        for (place, row) in shown {
            let is_marked = place == self.place;
            let (row, files) = &self.lines.rows[*row];
            let row = format!("{} {row}", if is_marked { '>' } else { ' ' });
            let row = fit_with_files(&row, files, width);
            lines.push(match is_marked && colours {
                true => format!("{REVERSE}{row}{PLAIN}"),
                false => row,
            });
        }
        if self.found.is_empty() {
            let text = "  Nothing has this text. Esc ends the search.";
            lines.push(fit(text, width));
        }
        if height > 1 {
            lines.resize(height - 1, String::new());
            let place = match self.found.len() {
                0 => "0".to_owned(),
                found => format!("{} of {found}", self.place + 1),
            };
            let keys = match (self.is_typing, self.search.is_empty()) {
                (true, _) => format!("/{}_   Enter keep   Esc clear", self.search),
                (false, true) => LIST_KEYS.to_owned(),
                (false, false) => format!("/{}   Esc clear   {LIST_KEYS}", self.search),
            };
            lines.push(foot(&keys, &place, width));
        }
        lines
    }
}

/// As much of a line of the details as fits into the window.
#[derive(Debug, PartialEq, Eq)]
struct Part {
    /// The number of the line that it is from.
    line: usize,
    colour: &'static str,
    text: String,
}

struct Details {
    text: String,
    /// The lines for this width.
    lines: Vec<Part>,
    width: usize,
    top: usize,
    page: usize,
}

impl Details {
    fn new(text: String) -> Self {
        Self {
            text,
            lines: Vec::new(),
            width: 0,
            top: 0,
            page: 1,
        }
    }

    /// Returns whether to go back to the list.
    fn press(&mut self, key: Key) -> bool {
        let page = self.page.saturating_sub(1).max(1);
        // `draw` takes care of the end.
        self.top = match key {
            Key::Char('q') | Key::Esc => return true,
            Key::Up | Key::Char('k') => self.top.saturating_sub(1),
            Key::Down | Key::Char('j') => self.top + 1,
            Key::PageUp => self.top.saturating_sub(page),
            Key::PageDown | Key::Char(' ') => self.top + page,
            Key::Home | Key::Char('g') => 0,
            Key::End | Key::Char('G') => self.lines.len(),
            _ => self.top,
        };
        false
    }

    fn draw(&mut self, width: usize, height: usize) -> Vec<String> {
        if self.width != width {
            let first = self.lines.get(self.top).map_or(0, |part| part.line);
            self.lines = wrapped(&self.text, width);
            self.width = width;
            // What was at the top stays there.
            self.top = self.lines.partition_point(|part| part.line < first);
        }
        let rows = rows_between(height, false);
        self.page = rows;
        self.top = self.top.min(self.lines.len().saturating_sub(rows));
        let shown = self.lines.iter().skip(self.top).take(rows);
        let mut lines: Vec<String> = shown
            .map(|part| match part.colour {
                "" => part.text.clone(),
                colour => format!("{colour}{}{PLAIN}", part.text),
            })
            .collect();
        if height > 1 {
            let last = self.top + lines.len();
            lines.resize(height - 1, String::new());
            let place = format!("{}-{last} of {}", self.top + 1, self.lines.len());
            lines.push(foot(DETAILS_KEYS, &place, width));
        }
        lines
    }
}

/// How many lines are left between the head and the foot. A very small window
/// has neither.
fn rows_between(height: usize, has_head: bool) -> usize {
    match height {
        0..=2 => 1,
        _ => height - 1 - usize::from(has_head),
    }
}

/// The keys, and where the user is, if there is room for both.
fn foot(keys: &str, place: &str, width: usize) -> String {
    let keys = safe(keys);
    let used = width_of(&keys) + width_of(place);
    match width.checked_sub(used) {
        Some(space @ 2..) => format!("{keys}{}{place}", " ".repeat(space)),
        _ => fit(&keys, width),
    }
}

/// Nothing in it can control the terminal, or change the order of the text.
/// Everything that comes from a record goes through this.
fn safe(text: &str) -> String {
    let replace = |c| if changes_direction(c) { '\u{fffd}' } else { c };
    visible(text).chars().map(replace).collect()
}

fn width_of(text: &str) -> usize {
    text.chars().map(|c| c.width().unwrap_or(0)).sum()
}

/// One line that is not wider than this.
fn fit(text: &str, width: usize) -> String {
    let text = safe(&text.replace('\t', " "));
    if width_of(&text) <= width {
        return text;
    }
    let mut short = first_part(&text, width.saturating_sub(1)).to_owned();
    short.push('…');
    short
}

/// The name of a file is at the end of its path, so that is kept.
fn fit_with_files(row: &str, files: &str, width: usize) -> String {
    let row = fit(row, width);
    match width.checked_sub(width_of(&row) + 2) {
        Some(space) if !files.is_empty() && space >= NARROW.min(files.width()) => {
            let files = cut_start(&safe(files), Some(space));
            fit(&format!("{row}  {files}"), width)
        }
        _ => row,
    }
}

/// As much as fits into this width.
fn first_part(text: &str, width: usize) -> &str {
    let mut used = 0;
    let end = text.char_indices().find(|(_, c)| {
        used += c.width().unwrap_or(0);
        used > width
    });
    &text[..end.map_or(text.len(), |(end, _)| end)]
}

/// Longer lines go on in the next one.
fn wrapped(text: &str, width: usize) -> Vec<Part> {
    let mut lines = Vec::new();
    for (number, line) in text.lines().enumerate() {
        let mut colour = "";
        let mut line = line;
        for known in COLOURS {
            let inner = line.strip_prefix(known);
            if let Some(inner) = inner.and_then(|line| line.strip_suffix(PLAIN)) {
                (colour, line) = (known, inner);
                break;
            }
        }
        let line = without_tabs(&safe(line));
        let mut rest = line.as_str();
        loop {
            let mut part = first_part(rest, width);
            // A wide character in a window of one column.
            if part.is_empty() && !rest.is_empty() {
                let end = rest
                    .char_indices()
                    .nth(1)
                    .map_or(rest.len(), |(end, _)| end);
                part = &rest[..end];
            }
            lines.push(Part {
                line: number,
                colour,
                text: part.to_owned(),
            });
            rest = &rest[part.len()..];
            if rest.is_empty() {
                break;
            }
        }
    }
    lines
}

fn without_tabs(line: &str) -> String {
    let mut text = String::new();
    let mut used = 0;
    for c in line.chars() {
        if c == '\t' {
            let space = TAB - used % TAB;
            text.extend(std::iter::repeat_n(' ', space));
            used += space;
        } else {
            text.push(c);
            used += c.width().unwrap_or(0);
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(rows: &[&str]) -> List {
        let lines = Lines {
            head: "COMMAND".to_owned(),
            rows: rows
                .iter()
                .map(|row| ((*row).to_owned(), String::new()))
                .collect(),
            more: vec!["app#12".to_owned(); rows.len()],
        };
        List::new(lines, false)
    }

    fn type_text(list: &mut List, text: &str) {
        for c in text.chars() {
            list.press(Key::Char(c));
        }
    }

    #[test]
    fn it_starts_with_the_newest() {
        let mut list = list(&["a", "b", "c", "d"]);
        assert_eq!(
            list.draw(9, 4, false),
            ["  COMMAND", "  c", "> d", "↑↓ choos…"]
        );
        list.press(Key::Up);
        list.press(Key::Char('k'));
        assert_eq!(list.draw(9, 4, false)[1..3], ["> b", "  c"]);
        list.press(Key::Down);
        assert_eq!(list.draw(9, 4, false)[1..3], ["  b", "> c"]);
        // Neither end can be passed.
        list.press(Key::Home);
        list.press(Key::PageUp);
        assert_eq!(list.draw(9, 4, false)[1..3], ["> a", "  b"]);
        list.press(Key::Char('G'));
        list.press(Key::Char('j'));
        assert_eq!(list.draw(9, 4, true)[2], "\x1b[7m> d\x1b[0m");
        let foot = list.draw(80, 4, false).remove(3);
        assert!(
            foot.starts_with(LIST_KEYS) && foot.ends_with(" 4 of 4"),
            "{foot}"
        );
    }

    #[test]
    fn the_search_keeps_the_chosen_row() {
        let mut list = list(&["vi a", "ls", "VI b", "pwd"]);
        list.press(Key::Up);
        assert_eq!(list.chosen, 2);
        type_text(&mut list, "/vi");
        assert_eq!(list.draw(60, 5, false)[1..3], ["  vi a", "> VI b"]);
        assert!(list.draw(60, 5, false)[4].starts_with("/vi_ "));
        type_text(&mut list, " a");
        assert_eq!(list.draw(60, 5, false)[1..3], ["> vi a", ""]);
        // The chosen row comes back.
        list.press(Key::Backspace);
        assert_eq!(list.found[list.place], 2);
        type_text(&mut list, "x");
        assert!(list.draw(60, 5, false)[1].contains("Nothing has this text"));
        assert!(matches!(list.press(Key::Enter), Pressed::Stay));
        assert!(matches!(list.press(Key::Enter), Pressed::Stay));
        list.press(Key::Esc);
        assert_eq!((list.found.len(), list.chosen, list.place), (4, 2, 2));

        // Now another one is chosen, and `q` is a letter while typing.
        type_text(&mut list, "/VI a");
        list.press(Key::Enter);
        assert!(matches!(list.press(Key::Enter), Pressed::Open(0)));
        list.press(Key::Esc);
        assert_eq!((list.found.len(), list.chosen, list.place), (4, 0, 0));
        type_text(&mut list, "/q");
        assert_eq!(list.found, [0; 0]);
        list.press(Key::Esc);
        // What is not in a column is found too.
        type_text(&mut list, "/app#12");
        assert_eq!(list.found.len(), 4);
    }

    #[test]
    fn the_name_of_a_file_is_kept() {
        let files = "/srv/data/hosts";
        assert_eq!(
            fit_with_files("> vi a", files, 30),
            "> vi a  /srv/data/hosts"
        );
        assert_eq!(fit_with_files("> vi a", files, 20), "> vi a  …/data/hosts");
        assert_eq!(fit_with_files("> vi a", files, 19), "> vi a");
        assert_eq!(fit_with_files("> vi a", "", 19), "> vi a");
    }

    #[test]
    fn any_size_works() {
        let text = "Command:   漢字 e\u{301}\n\x1b[32m+\ta\x1b[0m\n";
        for width in 1..30 {
            for height in 1..6 {
                let mut list = list(&["漢字かな", "a", "b"]);
                let mut details = Details::new(text.to_owned());
                for lines in [list.draw(width, height, false), details.draw(width, height)] {
                    assert!(lines.len() <= height);
                    for line in lines {
                        let line = line.replace("\x1b[32m", "").replace(PLAIN, "");
                        // A wide character cannot be cut in half.
                        assert!(width_of(&line) <= width.max(2), "{width} {line:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn details_are_wrapped() {
        let mut details = Details::new("abcdef\n\n\x1b[31m-\tb\x1b[0m\nc\n".to_owned());
        assert_eq!(
            details.draw(4, 8),
            [
                "abcd",
                "ef",
                "",
                "\x1b[31m-   \x1b[0m",
                "\x1b[31m    \x1b[0m",
                "\x1b[31mb\x1b[0m",
                "c",
                "↑↓ …"
            ]
        );
        details.press(Key::End);
        assert_eq!(details.draw(4, 3)[..2], ["\x1b[31mb\x1b[0m", "c"]);
        details.press(Key::Up);
        assert_eq!(
            details.draw(8, 3)[..2],
            ["\x1b[31m-       \x1b[0m", "\x1b[31mb\x1b[0m"]
        );
        assert!(!details.press(Key::Enter));
        assert!(details.press(Key::Esc));
    }

    #[test]
    fn nothing_controls_the_terminal() {
        let bad = "a\x1b[2J\x1b]0;x\x07\u{9b}31m\u{202e}b\r\x1b[31mc";
        let shown = "a^[[2J^[]0;x^G\u{fffd}31m\u{fffd}b^M^[[31mc";
        assert_eq!(fit(bad, 80), shown);
        assert_eq!(wrapped(bad, 80)[0].text, shown);
        let mut list = list(&[bad]);
        type_text(&mut list, "/");
        list.press(Key::Char('\u{202e}'));
        assert!(
            !list
                .draw(80, 5, false)
                .concat()
                .contains(['\x1b', '\u{202e}'])
        );
    }
}
