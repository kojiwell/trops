//! Recorded files that a command changes without naming them, as a script does.

mod common;

use std::fs;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::PathBuf;
use std::process::{Output, Stdio};
use std::time::Duration;

use common::repo::{run, snapshot, text};
use common::{Host, SHELLS, TROPS, assert_contains};
use serde_json::{Value, json};
use trops::git::Repo;
use trops::record::{Details, FileState, HowFound, Skipped};
use trops::recorded_files::LIMIT;

const AI: &[&str] = &["--by", "ai", "--tool", "some-agent"];

/// Calls trops as the hooks around a command do.
struct Work {
    host: Host,
    session: String,
}

impl Work {
    fn new() -> Self {
        let host = Host::new();
        let session = run(&host, &["on", "--print-session"]).trim().to_owned();
        Self { host, session }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.host.home.path().canonicalize().unwrap().join(name)
    }

    fn write(&self, name: &str, content: &str) {
        fs::write(self.path(name), content).unwrap();
    }

    fn call(&self, args: &[&str], line: &str) -> Output {
        let mut command = self.host.command(TROPS);
        command.args(args).env("TROPS_SESSION", &self.session);
        command.current_dir(self.path(""));
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = command.stderr(Stdio::piped()).spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(line.as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{args:?}: {err}");
        output
    }

    fn start(&self, who: &[&str], line: &str) {
        self.call(&[&["record-command", "--before"], who].concat(), line);
    }

    fn end(&self, who: &[&str], line: &str) {
        self.call(&[&["record-command", "--exit", "0"], who].concat(), line);
    }

    fn command(&self, line: &str, change: impl FnOnce()) {
        self.start(&[], line);
        change();
        self.end(&[], line);
    }

    /// Records the file for the first time.
    fn add(&self, name: &str, content: &str) {
        self.write(name, content);
        self.call(&["add", name], "");
    }

    fn changes(&self) -> Vec<String> {
        changes(&self.host)
    }

    fn list(&self) -> PathBuf {
        let mut lists = fs::read_dir(self.host.dir().join("state/recorded-files")).unwrap();
        let is_list = |path: &PathBuf| path.extension().is_some_and(|end| end == "json");
        lists
            .find_map(|e| Some(e.unwrap().path()).filter(is_list))
            .unwrap()
    }

    fn copies(&self) -> Vec<(PathBuf, u64)> {
        let place = self.host.dir().join("state/recorded-files/copies");
        let entries = fs::read_dir(place).into_iter().flatten().flatten();
        entries
            .map(|entry| (entry.path(), entry.metadata().unwrap().ino()))
            .collect()
    }
}

/// A file must have been quiet for a moment before trops trusts its time.
fn wait() {
    std::thread::sleep(Duration::from_millis(40));
}

/// Each change that was found around a command: its line, the name of the file,
/// and both versions.
fn changes(host: &Host) -> Vec<String> {
    let repo = Repo::new(host.dir().join("repo"));
    let mut found = Vec::new();
    for log in host.logs() {
        for record in &log {
            let Details::File(file) = &record.details else {
                continue;
            };
            if file.found.is_none() {
                continue;
            }
            assert_eq!(file.found, Some(HowFound::During));
            let of = log
                .iter()
                .find(|r| Some(&r.id) == file.of.as_ref())
                .unwrap();
            let Details::Command(command) = &of.details else {
                panic!("it belongs to no command");
            };
            let side = |state: &Option<FileState>| match state {
                None => "nothing".to_owned(),
                Some(FileState { blob: None, .. }) => "unknown".to_owned(),
                Some(FileState { blob: Some(id), .. }) => text(&repo.content(id).unwrap()),
            };
            let name = file.path.rsplit('/').next().unwrap();
            let (before, after) = (side(&file.before), side(&file.after));
            let line = &command.command;
            found.push(format!("{line} | {name}: {before} -> {after}"));
        }
    }
    found
}

#[test]
fn a_script_is_shown_with_what_it_changed() {
    for shell in SHELLS {
        let host = Host::new();
        let ran = host.shell(
            shell,
            "trops on
printf '#!/bin/sh\\nprintf v2 >target.conf\\n' >deploy.sh; chmod +x deploy.sh; printf v1 >target.conf
sh deploy.sh
trops log target.conf
printf v1 >target.conf
./deploy.sh
ls
trops show 3
trops diff target.conf",
        );
        assert_eq!(ran.err.matches("trops:").count(), 0, "{}", ran.err);
        assert_eq!(
            changes(&host),
            [
                "sh deploy.sh | target.conf: v1 -> v2",
                "./deploy.sh | target.conf: v1 -> v2"
            ],
            "{shell}"
        );
        let out = run(&host, &["log", "target.conf"]);
        assert!(!out.contains("outside trops"), "{out}");
        assert_contains(&out, "modified during the command  sh deploy.sh\n");
        assert_contains(&ran.out, "modified during the command  sh deploy.sh\n");
        assert_contains(&ran.out, "-v1");
        for args in [&["log"] as &[&str], &["log", "--markdown"]] {
            let args = [args, &["--all"]].concat();
            assert_contains(&run(&host, &args), " (modified during the command");
        }
        let json = run(&host, &["log", "--all", "--json"]);
        assert_eq!(json.matches(r#""found":"during""#).count(), 2, "{json}");
    }
}

#[test]
fn the_commands_of_an_ai_are_looked_at_too() {
    let work = Work::new();
    work.add("f", "1");
    let call = |event: &str| {
        let json = json!({
            "session_id": "d0677bb8", "cwd": work.path(""), "hook_event_name": event,
            "tool_name": "Bash", "tool_use_id": "toolu_1",
            "tool_input": {"command": "make"}, "tool_response": {"stdout": ""},
        });
        let out = work
            .call(&["hook", "claude-code"], &json.to_string())
            .stdout;
        assert_eq!(text(&out), "");
    };
    call("PreToolUse");
    work.write("f", "2");
    call("PostToolUse");
    assert_eq!(work.changes(), ["make | f: 1 -> 2"]);
}

#[test]
fn a_command_that_trops_capture_records_itself() {
    let work = Work::new();
    work.add("f", "1");
    work.write("x.sh", "printf 2 >f");
    work.call(&["capture", "--", "sh", "x.sh"], "");
    assert_eq!(work.changes(), ["trops capture -- sh x.sh | f: 1 -> 2"]);
}

#[test]
fn every_kind_of_change() {
    let work = Work::new();
    for name in ["same", "text", "mode", "gone", "named", "touched"] {
        work.add(name, "1");
    }
    work.command("sh x.sh >named", || {
        work.write("text", "2");
        work.write("named", "2");
        work.write("touched", "1");
        fs::set_permissions(work.path("mode"), fs::Permissions::from_mode(0o600)).unwrap();
        fs::remove_file(work.path("gone")).unwrap();
        work.write("new", "never recorded");
    });
    assert_eq!(
        work.changes(),
        [
            "sh x.sh >named | gone: 1 -> nothing",
            "sh x.sh >named | mode: 1 -> 1",
            "sh x.sh >named | text: 1 -> 2",
        ]
    );
    // Nothing is found twice.
    work.command("sh x.sh", || {});
    assert_eq!(work.changes().len(), 3);
}

#[test]
fn a_change_from_before_is_not_blamed_on_the_command() {
    for moment in [Duration::ZERO, Duration::from_millis(40)] {
        let work = Work::new();
        work.add("f", "1");
        work.add("gone", "1");
        work.write("f", "outside");
        fs::remove_file(work.path("gone")).unwrap();
        std::thread::sleep(moment);
        work.command("make", || {});
        assert_eq!(work.changes(), [] as [&str; 0]);
        work.command("make all", || {
            work.write("f", "2");
            work.write("gone", "2");
        });
        assert_eq!(
            work.changes(),
            [
                "make all | f: outside -> 2",
                "make all | gone: nothing -> 2"
            ]
        );
        let out = run(&work.host, &["log", "f", "--diff"]);
        assert_contains(&out, "(changed outside trops)");
        assert_contains(&out, "-outside");

        // Back to what was recorded.
        work.write("f", "outside");
        std::thread::sleep(moment);
        work.command("git pull", || work.write("f", "2"));
        assert_eq!(work.changes()[2..], ["git pull | f: outside -> 2"]);
    }
}

#[test]
fn a_file_that_stays_different_is_copied_once() {
    let work = Work::new();
    work.add("f", "1");
    work.write("f", "outside");
    wait();
    work.command("make", || {});
    let copies = work.copies();
    assert_eq!(copies.len(), 1);
    let mode = fs::metadata(&copies[0].0).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    for _ in 0..3 {
        work.command("make", || {});
    }
    assert_eq!(work.copies(), copies);

    // Without the copy, it is made again.
    fs::remove_file(&copies[0].0).unwrap();
    work.command("make", || work.write("f", "2"));
    assert_eq!(work.changes(), ["make | f: outside -> 2"]);

    // What was removed is not in a copy either.
    work.write("f", "plum-words");
    wait();
    work.command("make", || {});
    assert!(!work.copies().is_empty());
    run(
        &work.host,
        &["remove", "--yes", work.path("f").to_str().unwrap()],
    );
    for (path, content) in snapshot(&work.host) {
        assert!(!text(&content).contains("plum-words"), "{}", path.display());
    }
    work.command("make", || work.write("f", "3"));
    assert_eq!(work.changes(), [] as [&str; 0]);
}

#[test]
fn what_an_ai_did_is_not_repeated_for_the_person_who_started_it() {
    let work = Work::new();
    for name in ["edited", "script", "both", "created-not-yet"] {
        if name != "created-not-yet" {
            work.add(name, "1");
        }
    }
    work.start(&[], "some-agent");
    let edit = |name: &str, content: &str| {
        work.call(&[&["record-file", "--before"], AI, &[name]].concat(), "");
        work.write(name, content);
        work.call(&[&["record-file"], AI, &[name]].concat(), "");
    };
    edit("edited", "2");
    edit("edited", "3");
    edit("created-not-yet", "2");
    edit("both", "2");
    work.start(AI, "sh x.sh");
    work.write("script", "2");
    work.end(AI, "sh x.sh");
    // Nobody has recorded this.
    work.write("both", "3");
    work.end(&[], "some-agent");
    let mut changes = work.changes();
    changes.sort();
    assert_eq!(
        changes,
        ["sh x.sh | script: 1 -> 2", "some-agent | both: 2 -> 3"]
    );
}

#[test]
fn commands_that_only_read_are_not_looked_at() {
    let work = Work::new();
    work.add("f", "1");
    for line in [
        "tail -f g",
        "ls",
        "cd /",
        "cat g | grep x",
        "export A=1",
        "trops log",
    ] {
        work.command(line, || work.write("f", line));
    }
    assert_eq!(work.changes(), [] as [&str; 0]);
    work.write("f", "1");
    for line in [
        "cat $(sh x.sh)",
        "fg",
        "sudo make",
        "A=1 make",
        "cat g; make",
    ] {
        work.command(line, || work.write("f", line));
    }
    assert_eq!(work.changes().len(), 5);
}

#[test]
fn the_rules_about_content_stay() {
    let work = Work::new();
    work.add("login.key", "1");
    work.add("large", "1");
    work.add("binary", "1");
    fs::create_dir(work.path("quiet")).unwrap();
    work.add("quiet/f", "1");
    work.call(&["no-content", "add", "quiet"], "");
    work.command("make", || {
        work.write("login.key", "plum-words");
        work.write("large", &"x".repeat(1_100_000));
        work.write("binary", "\0");
        work.write("quiet/f", "plum-words");
    });
    let log = work.host.logs().remove(0);
    let found: Vec<_> = log
        .iter()
        .filter_map(|record| match &record.details {
            Details::File(file) if file.found.is_some() => {
                Some((file.path.rsplit('/').next().unwrap(), file.skipped.clone()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        found,
        [
            ("binary", Some(Skipped::Binary)),
            ("large", Some(Skipped::TooLarge)),
            ("login.key", Some(Skipped::Secret)),
        ]
    );
    for (path, content) in snapshot(&work.host) {
        assert!(!text(&content).contains("plum-words"), "{}", path.display());
    }
    // Without the content, the time and the size still tell.
    wait();
    for _ in 0..2 {
        work.command("make", || {});
    }
    assert_eq!(work.changes().len(), 3);
    work.command("make", || work.write("login.key", "2"));
    assert_eq!(work.changes().len(), 4);
}

#[test]
fn it_can_be_turned_off() {
    let work = Work::new();
    work.add("f", "1");
    let config = work.host.dir().join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    let status = || text_of(&work.call(&["status", "--on"], ""));
    assert!(!status().contains("Files:"), "{}", status());
    fs::write(
        &config,
        format!("{text}\n[recorded_files]\ncheck = false\n"),
    )
    .unwrap();
    work.command("make", || work.write("f", "2"));
    assert_eq!(work.changes(), [] as [&str; 0]);
    assert_contains(&status(), "Files:     recorded ones are only checked if");
    // What the line names is still recorded.
    work.command("sh x.sh f", || work.write("f", "3"));
    assert_eq!(work.host.logs()[0].len(), 5);
    fs::write(&config, text).unwrap();
    work.command("make", || work.write("f", "4"));
    assert_eq!(work.changes(), ["make | f: 3 -> 4"]);
}

fn text_of(output: &Output) -> String {
    text(&output.stdout)
}

#[test]
fn files_on_a_network_disk_are_left_out() {
    let work = Work::new();
    work.add("f", "1");
    work.command("make", || {});
    let mut list: Value = serde_json::from_slice(&fs::read(work.list()).unwrap()).unwrap();
    let path = work.path("f").to_str().unwrap().to_owned();
    assert_eq!(list["files"][&path]["on_network_disk"], false);
    // There is no such disk here. What is known about it counts.
    list["files"][&path]["on_network_disk"] = json!(true);
    fs::write(work.list(), list.to_string()).unwrap();
    work.command("make", || work.write("f", "2"));
    assert_eq!(work.changes(), [] as [&str; 0]);
    let status = text_of(&work.call(&["status", "--on"], ""));
    assert_contains(&status, "Files:     1 on a network disk are only checked");

    // The setting changes the list too, so the disk is asked again.
    let config = work.host.dir().join("config.toml");
    let more = "\n[recorded_files]\non_network_disks = true\n";
    fs::write(&config, fs::read_to_string(&config).unwrap() + more).unwrap();
    work.command("make", || work.write("f", "3"));
    assert_eq!(work.changes(), ["make | f: 2 -> 3"]);
}

#[test]
fn only_the_files_that_changed_last_are_looked_at() {
    let work = Work::new();
    let log = work.host.dir().join(format!("live/{}.jsonl", work.session));
    let mut lines = String::new();
    for number in 2..LIMIT + 5 {
        lines += &json!({
            "v": 1, "id": format!("{}-{number}", work.session),
            "time": format!("2026-12-24T01:{:02}:{:02}Z", number / 60, number % 60),
            "kind": "file", "actor": {"type": "human"}, "tags": [],
            "path": format!("/does-not-exist/{number}"), "change": "modified", "before": null,
            "after": {"owner": "user1", "group": "user1", "mode": "0644"},
        })
        .to_string();
        lines += "\n";
    }
    let text = fs::read_to_string(&log).unwrap();
    fs::write(&log, text + &lines).unwrap();
    work.add("f", "1");
    work.command("make", || work.write("f", "2"));
    assert_eq!(work.changes(), ["make | f: 1 -> 2"]);
    let status = text_of(&work.call(&["status", "--on"], ""));
    assert_contains(
        &status,
        "Files:     only the 1000 that changed last are checked",
    );
}

#[test]
fn a_problem_stops_neither_the_record_nor_the_named_files() {
    for shell in SHELLS {
        let host = Host::new();
        // No list can be kept there, and no copy.
        fs::create_dir_all(host.dir().join("state")).unwrap();
        fs::write(host.dir().join("state/recorded-files"), "").unwrap();
        let ran = host.shell(
            shell,
            "trops on\nprintf 1 >f\nprintf 2 >>f\nmake -v >/dev/null",
        );
        assert_eq!(ran.err.matches("trops:").count(), 0, "{}", ran.err);
        let log = host.logs().remove(0);
        let count =
            |wanted: fn(&Details) -> bool| log.iter().filter(|r| wanted(&r.details)).count();
        assert_eq!(count(|details| matches!(details, Details::Command(_))), 3);
        assert_eq!(count(|details| matches!(details, Details::File(_))), 2);
        assert!(log.iter().all(|r| match &r.details {
            Details::File(file) => file.found.is_none(),
            _ => true,
        }));
    }
}

/// A later version can find files in other ways.
#[test]
fn an_unknown_way_is_read_too() {
    let work = Work::new();
    work.add("f", "1");
    work.command("make", || work.write("f", "2"));
    let log = work.host.dir().join(format!("live/{}.jsonl", work.session));
    let text = fs::read_to_string(&log).unwrap();
    fs::write(&log, text.replace(r#""during""#, r#""new-way""#)).unwrap();
    let json = run(&work.host, &["log", "--all", "--json"]);
    assert_contains(&json, r#""found":"new-way""#);
    assert_contains(&run(&work.host, &["log", "f"]), "during the command");
}
