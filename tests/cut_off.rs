//! Commands whose output nobody reads to the end, such as `trops sync | head`.

mod common;

use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::process::{Command, Output, Stdio};

use common::{Host, TROPS, assert_contains};
use tempfile::TempDir;
use trops::record::Details;

/// A pipe that nobody reads any more. The reader has gone before the command
/// starts, so the first line fails already.
fn closed() -> Stdio {
    let (reader, writer) = io::pipe().unwrap();
    drop(reader);
    writer.into()
}

/// With one session, two files and a shared repository.
struct Work {
    host: Host,
    session: String,
    _shared: TempDir,
}

impl Work {
    fn new() -> Self {
        let shared = TempDir::new().unwrap();
        let git = Command::new("git")
            .args(["init", "-q", "--bare"])
            .arg(shared.path())
            .status();
        assert!(git.unwrap().success());
        let host = Host::named("host1", shared.path());
        for name in ["one.conf", "two.conf"] {
            fs::write(host.home.path().join(name), "1\n").unwrap();
        }
        for name in ["src", "lib"] {
            fs::create_dir(host.home.path().join(name)).unwrap();
        }
        let on = host.command(TROPS).args(["on", "--print-session"]).output();
        let session = String::from_utf8(on.unwrap().stdout).unwrap();
        Self {
            host,
            session: session.trim().to_owned(),
            _shared: shared,
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = self.host.command(TROPS);
        command.args(args).env("TROPS_SESSION", &self.session);
        command
    }

    /// Runs it with the output cut off, and with the messages cut off too if
    /// `both`.
    fn cut_off(&self, args: &[&str], input: &str, both: bool) -> Output {
        let mut command = self.command(args);
        command.stdin(Stdio::piped()).stdout(closed());
        command.stderr(if both { closed() } else { Stdio::piped() });
        let mut child = command.spawn().unwrap();
        // It does not matter if the command reads nothing.
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        child.wait_with_output().unwrap()
    }

    #[track_caller]
    fn check(&self, args: &[&str], input: &str, both: bool, code: i32) {
        let output = self.cut_off(args, input, both);
        let err = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(code), "{args:?}: {err}");
        assert!(!err.contains("panicked"), "{args:?}: {err}");
    }

    /// The names of the files with a record.
    fn recorded(&self) -> Vec<String> {
        let records = self.host.logs().into_iter().flatten();
        let mut names: Vec<_> = records
            .filter_map(|record| match record.details {
                Details::File(file) => Path::new(&file.path)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect();
        names.sort();
        names
    }

    fn out(&self, args: &[&str]) -> String {
        String::from_utf8(self.command(args).output().unwrap().stdout).unwrap()
    }
}

#[test]
fn every_command_ends_quietly() {
    for both in [false, true] {
        let work = Work::new();
        let session = work.session.clone();
        let commands: &[&[&str]] = &[
            &["--help"],
            &["--version"],
            &["setup"],
            &["shell-init", "zsh"],
            &["shell-init", "bash"],
            &["on", "--print-session"],
            &["tag"],
            &["tag", "app"],
            &["tag"],
            &["tag", "--id", &session, "old"],
            &["tag", "--id", &session, "--remove", "old"],
            &["note", "Some text"],
            &["add", "one.conf", "two.conf"],
            &["record-command", "--exit", "0", "touch one.conf"],
            &[
                "record-command",
                "--by",
                "ai",
                "--tool",
                "some-agent",
                "--tool-session",
                "1",
                "--exit",
                "0",
                "make",
            ],
            &["record-file", "one.conf"],
            &["capture", "--", "echo", "text"],
            &["status"],
            &["log"],
            &["log", "--limit", "1"],
            &["log", "--json"],
            &["log", "--markdown"],
            &["log", "one.conf"],
            &["files"],
            &["diff", "one.conf"],
            &["show", &format!("{session}-1")],
            &["no-content", "list"],
            &["no-content", "add", "src", "lib"],
            &["no-content", "add", "src"],
            &["no-content", "list"],
            &["no-content", "remove", "src"],
            &["remove", "--keep-records", "one.conf"],
            &["log", "one.conf"],
            &["remove", "--dry-run", "one.conf"],
            &["remove", "--yes", "one.conf", "src"],
            &["remove", "one.conf"],
            &["sync", "--dry-run"],
            &["sync"],
            &["tag", "--clear"],
        ];
        for args in commands {
            work.check(args, "", both, 0);
        }
        // This one reports a problem in its output.
        work.check(&["hook", "claude-code"], "not json", both, 0);
        // Mistakes still count as mistakes.
        work.check(&["off"], "", both, 1);
        work.check(&["add", "missing.conf"], "", both, 1);
        work.check(&["remove", "missing.conf"], "", both, 1);
        work.check(&["no-content", "remove", "/missing"], "", both, 1);
        work.check(&["unknown"], "", both, 2);
    }
}

#[test]
fn the_work_is_complete() {
    let work = Work::new();
    work.check(&["add", "one.conf", "two.conf"], "", false, 0);
    assert_eq!(work.recorded(), ["one.conf", "two.conf"]);
    work.check(&["no-content", "add", "src", "lib"], "", false, 0);
    assert_eq!(work.out(&["no-content", "list"]).lines().count(), 2);
    work.check(&["remove", "--yes", "one.conf", "two.conf"], "", false, 0);
    assert!(work.recorded().is_empty());
    for name in ["one.conf", "two.conf"] {
        assert_contains(&work.out(&["remove", name]), "was already removed");
    }

    // Also after a message about a file before it.
    let work = Work::new();
    work.check(&["add", "missing.conf", "two.conf"], "", true, 1);
    assert_eq!(work.recorded(), ["two.conf"]);
}

/// Only a reader that has gone is fine.
#[test]
#[cfg(target_os = "linux")]
fn a_full_disk_is_still_a_failure() {
    let work = Work::new();
    work.check(&["note", "Some text"], "", false, 0);
    for args in [&["status"][..], &["shell-init", "bash"], &["log"]] {
        let full = fs::OpenOptions::new().write(true).open("/dev/full");
        let output = work.command(args).stdout(full.unwrap()).output().unwrap();
        assert!(!output.status.success(), "{args:?}");
        assert_contains(&String::from_utf8(output.stderr).unwrap(), "No space left");
    }
}
