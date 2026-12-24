//! `trops log <file>`: the history of one file.

mod common;

use std::fs;

use common::{Host, SHELLS, TROPS, assert_contains};

fn trops(host: &Host, args: &[&str]) -> (String, String) {
    let output = host.command(TROPS).args(args).output().unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (text(output.stdout), text(output.stderr))
}

/// The rows without the first two columns, which hold the time and the ID.
fn rows(host: &Host, args: &[&str]) -> Vec<String> {
    let (table, message) = trops(host, &[&["log", "f"], args].concat());
    let head = table.lines().next().unwrap_or_else(|| panic!("{message}"));
    let column = head.find("VERSION").unwrap();
    let words = |line: &str| line.split_whitespace().collect::<Vec<_>>().join(" ");
    let lines = table.lines().skip(1);
    lines.map(|line| words(&line[column..])).collect()
}

// The content IDs of "a\n", "a\nb\n" and so on.
const A: &str = "7898192";
const AB: &str = "422c2b7";
const ABC: &str = "de98044";

fn append(host: &Host, text: &str) {
    let path = host.home.path().join("f");
    let old = fs::read_to_string(&path).unwrap_or_default();
    fs::write(path, old + text).unwrap();
}

/// The times in the log have no parts of a second.
fn next_second() {
    std::thread::sleep(std::time::Duration::from_millis(1100));
}

#[test]
fn every_change_is_listed() {
    for shell in SHELLS {
        let host = Host::new();
        append(&host, "a\n");
        // A small command between them, and a second session.
        host.shell(shell, "trops on\necho b >>f\nls");
        append(&host, "c\n");
        next_second();
        host.shell(shell, "trops on\nchmod 600 f\nrm f\necho a >f");

        assert_eq!(
            rows(&host, &[]),
            [
                format!("{A} (before the first record)"),
                format!("{AB} modified echo b >>f"),
                format!("{ABC} (changed outside trops)"),
                format!("{ABC} modified, 0644 -> 0600 chmod 600 f"),
                "deleted rm f".to_owned(),
                format!("{A} created echo a >f"),
            ]
        );
        // Git gives the same content the same ID.
        let hash = host.command("git").args(["hash-object", "f"]).output();
        let hash = String::from_utf8(hash.unwrap().stdout).unwrap();
        assert!(hash.starts_with(A));
    }
}

#[test]
fn the_differences() {
    let host = Host::new();
    append(&host, "a\n");
    host.shell("zsh", "trops on\necho b >>f");
    append(&host, "c\n");
    next_second();
    host.shell("zsh", "trops on\nrm f");
    let (text, _) = trops(&host, &["log", "f", "--diff"]);
    for part in [
        "echo b >>f\n\n@@ -1 +1,2 @@\n a\n+b\n\n",
        "(changed outside trops)\n\n@@ -1,2 +1,3 @@\n a\n b\n+c\n\n",
        "rm f\n\n@@ -1,3 +0,0 @@\n-a\n-b\n-c\n",
    ] {
        assert_contains(&text, part);
    }

    let (json, _) = trops(&host, &["log", "f", "--diff", "--json"]);
    let changes: Vec<serde_json::Value> = json
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0]["kind"], "file");
    assert_eq!(changes[0]["diff"], "@@ -1 +1,2 @@\n a\n+b\n");
}

#[test]
fn filters_choose_the_changes() {
    let host = Host::new();
    append(&host, "a\n");
    host.shell("zsh", "trops on\necho b >>f\ntrops tag app#12\necho c >>f");
    let ai = ["--by", "ai", "--tool", "some-agent", "--tool-session", "1"];
    trops(
        &host,
        &[&["record-file", "--before"], &ai[..], &["f"]].concat(),
    );
    append(&host, "d\n");
    trops(&host, &[&["record-file"], &ai[..], &["f"]].concat());

    let all = rows(&host, &[]);
    assert_eq!(all.len(), 4);
    assert!(all[1].ends_with("modified human echo b >>f"), "{all:?}");
    assert!(all[3].ends_with("modified some-agent (file)"), "{all:?}");
    let count = |args: &[&str]| rows(&host, args).len();
    assert_eq!(
        rows(&host, &["--tag", "app#12"]),
        [format!("{ABC} modified echo c >>f")]
    );
    assert_eq!(count(&["--by", "ai"]), 1);
    assert_eq!(count(&["--since", "1h"]), 4);
    assert_eq!(count(&["--limit", "2"]), 2);
    let (_, message) = trops(&host, &["log", "f", "--limit", "2"]);
    assert_contains(&message, "One earlier row is not shown");
    let (_, message) = trops(&host, &["log", "f", "--since", "2100-01-01"]);
    assert_eq!(message, "Nothing to show.\n");
}

#[test]
fn versions_without_content_say_why() {
    let host = Host::new();
    fs::write(host.home.path().join(".env"), "A=1\n").unwrap();
    host.shell("zsh", "trops on\necho B=2 >>.env\ntrops log .env > out");
    let out = fs::read_to_string(host.home.path().join("out")).unwrap();
    assert_contains(&out, "modified, secret  echo B=2 >>.env");
    assert!(!out.contains("VERSION"), "{out}");
}

#[test]
fn a_file_without_a_history() {
    let host = Host::new();
    let (_, message) = trops(&host, &["log", "f"]);
    assert_contains(&message, "/f was not recorded yet");
    let (_, message) = trops(&host, &["log", "--diff"]);
    assert_contains(&message, "<FILE>");
    // After an edit there is nothing to compare, so the way here is shown.
    host.shell("zsh", "trops on\necho a >f");
    assert_contains(&trops(&host, &["diff", "f"]).0, "trops log --diff");
}
