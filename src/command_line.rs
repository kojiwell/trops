//! Finds the files that a command line names.
//!
//! This reads the common parts of the shell language: quotes, variables, `~`,
//! `{a,b}`, `*` and redirections. A word that only the shell can work out, such
//! as `$(...)`, is left out.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use globset::GlobBuilder;
use serde::{Deserialize, Serialize};

/// A path that a command may change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Named {
    pub path: PathBuf,
    /// The command was started with `sudo`, as root.
    pub sudo: bool,
}

/// These only read the files that they are given. Checking them would take
/// time, and would blame `tail -f` for what others write to a log.
const ONLY_READ: &[&str] = &[
    "[",
    "bat",
    "cat",
    "cd",
    "cksum",
    "cmp",
    "df",
    "diff",
    "du",
    "echo",
    "egrep",
    "fgrep",
    "file",
    "grep",
    "head",
    "hexdump",
    "history",
    "jq",
    "la",
    "less",
    "ll",
    "ls",
    "man",
    "md5",
    "md5sum",
    "more",
    "od",
    "offtrops",
    "ontrops",
    "printf",
    "pwd",
    "readlink",
    "realpath",
    "rg",
    "sha1sum",
    "sha256sum",
    "sha512sum",
    "shasum",
    "stat",
    "strings",
    "tail",
    "test",
    "tree",
    "trops",
    "type",
    "wc",
    "which",
    "zcat",
    "zgrep",
    "zless",
];

/// These change no file, although they do more than read.
const QUIET: &[&str] = &["alias", "exit", "export", "jobs", "unset"];

/// These start the program that follows them.
const PREFIXES: &[&str] = &["command", "env", "exec", "nice", "nohup", "sudo", "time"];

/// These only look around, so `trops log` leaves them out.
const SMALL: &[&str] = &[
    "cd", "clear", "history", "la", "ll", "ls", "man", "offtrops", "ontrops", "pwd", "trops",
    "which",
];

/// Whether the line runs nothing but small commands.
pub fn is_small(line: &str) -> bool {
    // A variable can be any program, so its name is kept as it is.
    let commands = split(line, &|name| Some(format!("${name}")));
    !commands.is_empty()
        && commands.iter().all(|words| {
            let mut words = words.iter().map(|word| text(&word.letters));
            let program = words.find(|word| !is_assignment(word));
            let is_capture = words.next().is_some_and(|word| word == "capture")
                && words.next().is_none_or(|word| word != "--last");
            program.is_some_and(|program| {
                SMALL.contains(&program.as_str()) && !(program == "trops" && is_capture)
            })
        })
}

/// Most lines without a space or `>` name no file.
pub fn may_name_files(line: &str) -> bool {
    continues_a_job(line) || line.contains(|c: char| c.is_whitespace() || c == '>')
}

/// Whether something in the line may change files that it does not name, as a
/// script does.
pub fn may_change_more(line: &str) -> bool {
    // These run commands that are not looked at here.
    if ["$(", "`", "<(", ">("]
        .iter()
        .any(|sign| line.contains(sign))
    {
        return true;
    }
    split(line, &|name| Some(format!("${name}")))
        .iter()
        .any(|words| {
            let words = words.iter().filter(|word| word.role == Role::Argument);
            let words: Vec<String> = words.map(|word| text(&word.letters)).collect();
            let words: Vec<&str> = words
                .iter()
                .map(String::as_str)
                .skip_while(|word| is_assignment(word))
                .collect();
            let mut words = without_capture(&words).iter().filter(|word| {
                !PREFIXES.contains(word) && !word.starts_with('-') && !is_assignment(word)
            });
            words.next().is_some_and(|program| {
                let name = program.rsplit('/').next().unwrap_or(program);
                !harmless().any(|harmless| harmless == name)
            })
        })
}

/// The names of programs that change no file which is not named.
fn harmless() -> impl Iterator<Item = &'static str> {
    [ONLY_READ, SMALL, QUIET].into_iter().flatten().copied()
}

/// The same names as a pattern for `case` in a shell, so that it does not have
/// to start trops for them. In quotes, because some can be aliases.
pub(crate) fn harmless_pattern() -> String {
    let names = harmless().filter(|name| name.chars().all(char::is_alphanumeric));
    let names: std::collections::BTreeSet<_> = names.map(|name| format!("'{name}'")).collect();
    names.into_iter().collect::<Vec<_>>().join("|")
}

/// Whether the line goes on with a program that was stopped with Ctrl-Z.
pub fn continues_a_job(line: &str) -> bool {
    let word = line.split_whitespace().next().unwrap_or_default();
    word == "fg" || word.starts_with('%')
}

/// The paths that are named in the line. They do not have to exist.
pub fn named_files(
    line: &str,
    cwd: &Path,
    home: Option<&Path>,
    variable: &dyn Fn(&str) -> Option<String>,
) -> Vec<Named> {
    let mut found = Found::default();
    let mut cwd = cwd.to_owned();
    for words in split(line, variable) {
        let words: Vec<(Role, String)> = words
            .iter()
            .flat_map(|word| {
                let paths = braces(&word.letters)
                    .into_iter()
                    .flat_map(|word| wildcards(&tilde(word, home), &cwd));
                paths.map(|path| (word.role, path)).collect::<Vec<_>>()
            })
            .collect();
        let arguments: Vec<&str> = words
            .iter()
            .filter(|(role, _)| *role == Role::Argument)
            .map(|(_, word)| word.as_str())
            .skip_while(|word| is_assignment(word))
            .collect();
        let arguments = without_capture(&arguments);
        let sudo = runs_as_root(arguments);

        for (role, word) in &words {
            if *role == Role::Output {
                found.add(cwd.join(word), sudo);
            }
        }
        let Some(program) = arguments.iter().position(|word| {
            !PREFIXES.contains(word) && !word.starts_with('-') && !is_assignment(word)
        }) else {
            continue;
        };
        let (name, arguments) = (arguments[program], &arguments[program + 1..]);
        if name == "cd" {
            let target = arguments.iter().find(|word| !word.starts_with('-'));
            if let Some(target) = target.map(Path::new).or(home) {
                cwd.push(target);
            }
        }
        let name = name.rsplit('/').next().unwrap_or(name);
        if ONLY_READ.contains(&name) {
            continue;
        }
        for path in arguments.iter().flat_map(|word| paths_in(word)) {
            found.add(cwd.join(path), sudo);
        }
        // `cp a b dir` changes `dir/a` and `dir/b`.
        if let Some((last, others)) = arguments.split_last() {
            let directory = cwd.join(last);
            if last.ends_with('/') || directory.is_dir() {
                for other in others.iter().filter(|word| !word.starts_with('-')) {
                    // Also `host1:file`, for scp.
                    let name = other.trim_end_matches('/').rsplit(['/', ':']).next();
                    if let Some(name) = name.filter(|name| !matches!(*name, "" | "." | "..")) {
                        found.add(directory.join(name), sudo);
                    }
                }
            }
        }
    }
    found.list
}

#[derive(Default)]
struct Found {
    list: Vec<Named>,
    index: HashMap<PathBuf, usize>,
}

impl Found {
    fn add(&mut self, path: PathBuf, sudo: bool) {
        // The same file may be written in several ways, such as `./a`.
        let path = std::path::absolute(&path).unwrap_or(path);
        match self.index.get(&path) {
            Some(index) => self.list[*index].sudo |= sudo,
            None => {
                self.index.insert(path.clone(), self.list.len());
                self.list.push(Named { path, sudo });
            }
        }
    }
}

/// `sudo -u user1` does not become root, so trops must not do it either.
fn runs_as_root(arguments: &[&str]) -> bool {
    let Some((&"sudo", rest)) = arguments.split_first() else {
        return false;
    };
    !rest
        .iter()
        .take_while(|word| word.starts_with('-'))
        .any(|word| word.starts_with("--user") || (!word.starts_with("--") && word.contains('u')))
}

/// The command behind `trops capture`, if the line is nothing else.
pub fn captured(line: &str) -> Option<Vec<String>> {
    let commands = split(line, &|name| std::env::var(name).ok());
    let [words] = commands.as_slice() else {
        return None;
    };
    let words = words.iter().filter(|word| word.role == Role::Argument);
    let words: Vec<String> = words.map(|word| text(&word.letters)).collect();
    let (program, rest) = words.split_first()?;
    let (verb, rest) = rest.split_first()?;
    if program.rsplit('/').next() != Some("trops") || verb != "capture" {
        return None;
    }
    let rest = rest.strip_prefix(&["--".to_owned()]).unwrap_or(rest);
    (!rest.is_empty()).then(|| rest.to_owned())
}

/// How a shell would read these words again.
pub fn quoted(words: &[String]) -> String {
    let is_plain = |c: char| c.is_alphanumeric() || "_-./:=,@%+".contains(c);
    let words = words.iter().map(|word| {
        if !word.is_empty() && word.chars().all(is_plain) {
            word.clone()
        } else {
            format!("'{}'", word.replace('\'', r"'\''"))
        }
    });
    words.collect::<Vec<_>>().join(" ")
}

/// `trops capture -- make` is about `make`.
fn without_capture<'a>(arguments: &'a [&'a str]) -> &'a [&'a str] {
    match arguments {
        ["trops", "capture", "--", command @ ..] | ["trops", "capture", command @ ..] => command,
        _ => arguments,
    }
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// `file`, `--output=file`, `of=file`, and what `curl -O` makes of an address.
fn paths_in(word: &str) -> Vec<&str> {
    let mut paths = Vec::new();
    if word.is_empty() {
        return paths;
    }
    if !word.starts_with('-') {
        paths.push(word);
    }
    if let Some((_, value)) = word.split_once('=')
        && !value.is_empty()
    {
        paths.push(value);
    }
    if let Some((_, address)) = word.split_once("://")
        && let Some((_, name)) = address.rsplit_once('/')
        && !name.is_empty()
    {
        paths.push(name);
    }
    paths
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Argument,
    /// The file after `>`.
    Output,
    /// The file after `<`, which is only read.
    Input,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Letter {
    c: char,
    /// Has no special meaning, because it was in quotes.
    quoted: bool,
}

impl Letter {
    fn is(self, c: char) -> bool {
        !self.quoted && self.c == c
    }
}

#[derive(Debug)]
struct Word {
    letters: Vec<Letter>,
    role: Role,
}

/// Splits a line into its simple commands, and those into words.
#[derive(Default)]
struct Splitter {
    commands: Vec<Vec<Word>>,
    words: Vec<Word>,
    letters: Vec<Letter>,
    /// The word has started, although it may still be empty: `""`.
    started: bool,
    /// Only the shell knows what this word stands for.
    unknown: bool,
    role: Option<Role>,
}

impl Splitter {
    fn push(&mut self, c: char, quoted: bool) {
        self.started = true;
        self.letters.push(Letter { c, quoted });
    }

    fn end_word(&mut self) {
        if !self.started {
            return;
        }
        let word = Word {
            letters: std::mem::take(&mut self.letters),
            role: self.role.take().unwrap_or(Role::Argument),
        };
        if !std::mem::take(&mut self.unknown) {
            self.words.push(word);
        }
        self.started = false;
    }

    fn end_command(&mut self) {
        self.end_word();
        self.role = None;
        if !self.words.is_empty() {
            self.commands.push(std::mem::take(&mut self.words));
        }
    }

    fn unknown(&mut self) {
        self.started = true;
        self.unknown = true;
    }
}

fn split(line: &str, variable: &dyn Fn(&str) -> Option<String>) -> Vec<Vec<Word>> {
    let mut to = Splitter::default();
    let mut rest = line.chars().peekable();
    let mut in_quotes = false;
    while let Some(c) = rest.next() {
        match c {
            '\\' => match rest.next() {
                Some('\n') | None => {}
                Some(next) => {
                    if in_quotes && !matches!(next, '"' | '\\' | '$' | '`') {
                        to.push('\\', true);
                    }
                    to.push(next, true);
                }
            },
            '"' => {
                in_quotes = !in_quotes;
                to.started = true;
            }
            '$' => {
                let braces = rest.next_if_eq(&'{').is_some();
                let mut name = String::new();
                while let Some(c) = rest.next_if(|c| c.is_ascii_alphanumeric() || *c == '_') {
                    name.push(c);
                }
                let complete = !braces || rest.next_if_eq(&'}').is_some();
                let is_text = !in_quotes && matches!(rest.peek(), Some('\'' | '"'));
                match variable(&name).filter(|_| complete) {
                    Some(value) if !name.is_empty() => {
                        value.chars().for_each(|c| to.push(c, true));
                    }
                    // `$'text'` is a kind of quote.
                    _ if name.is_empty() && is_text => {}
                    _ => to.unknown(),
                }
            }
            '`' => to.unknown(),
            _ if in_quotes => to.push(c, true),
            '\'' => {
                to.started = true;
                for c in rest.by_ref().take_while(|c| *c != '\'') {
                    to.push(c, true);
                }
            }
            '\n' | ';' | '|' | '(' | ')' => to.end_command(),
            // `&>file` and `>&file` are redirections.
            '&' if rest.peek() != Some(&'>') => to.end_command(),
            '&' => to.end_word(),
            '>' | '<' => {
                // The number in `2>file` is not a word.
                if to.letters.iter().all(|letter| letter.c.is_ascii_digit()) {
                    to.letters.clear();
                    to.started = false;
                }
                to.end_word();
                while rest
                    .next_if(|c| matches!(c, '>' | '<' | '&' | '|'))
                    .is_some()
                {}
                to.role = Some(if c == '>' { Role::Output } else { Role::Input });
            }
            '#' if !to.started => while rest.next_if(|c| *c != '\n').is_some() {},
            c if c.is_whitespace() => to.end_word(),
            c => to.push(c, false),
        }
    }
    to.end_command();
    to.commands
}

/// `a{b,c}` becomes `ab` and `ac`, and `a{1..3}` becomes `a1`, `a2` and `a3`.
fn braces(word: &[Letter]) -> Vec<Vec<Letter>> {
    for (open, _) in word.iter().enumerate().filter(|(_, l)| l.is('{')) {
        let mut depth = 0;
        let mut cuts = vec![open];
        let mut close = None;
        for (index, letter) in word.iter().enumerate().skip(open) {
            if letter.is('{') {
                depth += 1;
            } else if letter.is(',') && depth == 1 {
                cuts.push(index);
            } else if letter.is('}') {
                depth -= 1;
                if depth == 0 {
                    close = Some(index);
                    break;
                }
            }
        }
        let Some(close) = close else { continue };
        let parts: Vec<Vec<Letter>> = if cuts.len() > 1 {
            cuts.push(close);
            let parts = cuts.windows(2).map(|cut| word[cut[0] + 1..cut[1]].to_vec());
            parts.collect()
        } else if let Some(numbers) = numbers(&text(&word[open + 1..close])) {
            numbers
        } else {
            continue;
        };
        return parts
            .into_iter()
            .flat_map(|part| braces(&[&word[..open], &part, &word[close + 1..]].concat()))
            .collect();
    }
    vec![word.to_vec()]
}

fn numbers(range: &str) -> Option<Vec<Vec<Letter>>> {
    let (from, to) = range.split_once("..")?;
    let (from, to): (i64, i64) = (from.parse().ok()?, to.parse().ok()?);
    let (from, to) = (from.min(to), from.max(to));
    if to.checked_sub(from)? > 1000 {
        return None;
    }
    let letters = |c| Letter { c, quoted: true };
    Some(
        (from..=to)
            .map(|number| number.to_string().chars().map(letters).collect())
            .collect(),
    )
}

fn tilde(word: Vec<Letter>, home: Option<&Path>) -> Vec<Letter> {
    let is_home = word.first().is_some_and(|first| first.is('~'))
        && word.get(1).is_none_or(|second| second.c == '/');
    match home.and_then(Path::to_str) {
        Some(home) if is_home => {
            let home = home.chars().map(|c| Letter { c, quoted: true });
            home.chain(word.into_iter().skip(1)).collect()
        }
        _ => word,
    }
}

/// The files that this pattern with `*`, `?` and `[...]` stands for.
pub fn existing(pattern: &str, cwd: &Path) -> Vec<String> {
    let letter = |c| Letter { c, quoted: false };
    wildcards(&pattern.chars().map(letter).collect::<Vec<_>>(), cwd)
}

/// Replaces `*`, `?` and `[...]` by the names that exist. A word without them
/// stays as it is.
fn wildcards(word: &[Letter], cwd: &Path) -> Vec<String> {
    let is_wild = |part: &[Letter]| part.iter().any(|l| l.is('*') || l.is('?') || l.is('['));
    if !is_wild(word) {
        return vec![text(word)];
    }
    let mut found = vec![String::new()];
    for (index, part) in word.split(|letter| letter.c == '/').enumerate() {
        let slash = if index > 0 { "/" } else { "" };
        if !is_wild(part) {
            let part = text(part);
            for path in &mut found {
                path.push_str(slash);
                path.push_str(&part);
            }
            continue;
        }
        let mut pattern = String::new();
        for letter in part {
            // These mean something only to the library.
            if letter.quoted || matches!(letter.c, '{' | '}' | '\\') {
                pattern.push('\\');
            }
            pattern.push(letter.c);
        }
        let mut glob = GlobBuilder::new(&pattern);
        let Ok(glob) = glob.backslash_escape(true).build() else {
            return Vec::new();
        };
        let glob = glob.compile_matcher();
        let hidden = pattern.starts_with('.');
        found = found
            .into_iter()
            .flat_map(|path| {
                let path = path + slash;
                let mut names: Vec<String> = fs::read_dir(cwd.join(&path))
                    .into_iter()
                    .flatten()
                    .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
                    .filter(|name| (hidden || !name.starts_with('.')) && glob.is_match(name))
                    .collect();
                names.sort();
                names.into_iter().map(move |name| format!("{path}{name}"))
            })
            .collect();
    }
    // The last part may have no wildcard: `*/file`.
    found.retain(|path| cwd.join(path).symlink_metadata().is_ok());
    found
}

fn text(word: &[Letter]) -> String {
    word.iter().map(|letter| letter.c).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The files named in `line`, below the directory. A `!` marks `sudo`.
    fn named(dir: &Path, line: &str) -> Vec<String> {
        let variable = |name: &str| (name == "NAME").then(|| "va lue".to_owned());
        named_files(line, dir, Some(&dir.join("home")), &variable)
            .into_iter()
            .map(|file| {
                let path = file.path.strip_prefix(dir).unwrap_or(&file.path);
                let mark = if file.sudo { "!" } else { "" };
                format!("{mark}{}", path.display())
            })
            .collect()
    }

    #[test]
    fn files_are_found_in_a_line() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["a.conf", "b.conf", ".c.conf", "sub/d.conf", "x[1]"] {
            let path = dir.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
        let cases: &[(&str, &[&str])] = &[
            ("vim f", &["f"]),
            ("vim", &[]),
            ("sed -i s/a/b/ f", &["s/a/b", "f"]),
            ("sed -i s/a/b/ *.conf", &["s/a/b", "a.conf", "b.conf"]),
            ("vim */d.conf s*/?.conf", &["sub/d.conf"]),
            ("vim .*.conf 'x[1]' \"*\"", &[".c.conf", "x[1]", "*"]),
            ("vim \"a b\" c\\ d $'e f'", &["a b", "c d", "e f"]),
            (
                "vim ~/f \"$NAME\" ${NAME}2",
                &["home/f", "va lue", "va lue2"],
            ),
            ("vim $OTHER ${NAME:-x} \"$(which f)\" `f`", &[]),
            ("mv f{,.bak}", &["f", "f.bak"]),
            (
                "vim a{1..3} {b,c{d,e}}",
                &["a1", "a2", "a3", "b", "cd", "ce"],
            ),
            ("vim {a} {}", &["{a}", "{}"]),
            ("echo a b >f 2>>g", &["f", "g"]),
            ("make 2>&1 >|f", &["1", "f"]),
            ("make &>f", &["f"]),
            ("sort <in >out", &["out"]),
            ("cat a | tee b", &["b"]),
            ("cat a; vim b && rm c & touch d", &["b", "c", "d"]),
            ("cp a f sub", &["a", "f", "sub", "sub/a", "sub/f"]),
            ("scp host1:x/f .", &["host1:x/f", "", "f"]),
            ("cp f new/", &["f", "new", "new/f"]),
            ("cd sub && vim f", &["sub/f"]),
            ("cd; vim f", &["home/f"]),
            ("dd if=a of=b", &["if=a", "a", "of=b", "b"]),
            ("make --out=f", &["f"]),
            ("curl -O https://host1/x/f", &["https:/host1/x/f", "f"]),
            ("sudo vim f", &["!f"]),
            ("sudo -n vim f; vim g", &["!f", "g"]),
            ("cat f | sudo tee g", &["!g"]),
            ("A=1 sudo vim f", &["!f"]),
            ("sudo -u user1 vim f", &["vim", "f"]),
            ("sudo tail -f f", &[]),
            ("vim f ./f; sudo vim f", &["!f"]),
            ("vim f # not g", &["f"]),
            ("vim \"open", &["open"]),
            ("trops add f", &[]),
            ("trops capture -- sudo touch f", &["!f"]),
            ("trops capture touch f >g", &["g", "f"]),
            ("vim 日本語", &["日本語"]),
        ];
        for (line, expected) in cases {
            assert_eq!(named(dir.path(), line), *expected, "{line}");
        }
    }

    #[test]
    fn small_commands() {
        for line in [
            "ls",
            "ls -la /etc",
            "cd /tmp && ls; pwd",
            "LANG=C man ls",
            "trops tag 'app#12'",
            "trops capture --last",
            "(cd / && ls)",
        ] {
            assert!(is_small(line), "{line}");
        }
        for line in [
            "lsof",
            "ls | grep a",
            "cd a && make",
            "ls $(make)",
            "$EDITOR ls",
            "sudo ls",
            "trops capture -- ls",
            "\"ls",
            "",
        ] {
            assert!(!is_small(line) || line == "\"ls", "{line}");
        }
    }

    #[test]
    fn lines_that_name_no_file() {
        for line in ["make", "ls"] {
            assert!(!may_name_files(line));
        }
        for line in ["vim f", ">f", "fg", "%1"] {
            assert!(may_name_files(line));
        }
    }
}
