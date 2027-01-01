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

    /// As the shell does it, which knows how long the command ran.
    fn end_after(&self, who: &[&str], line: &str, ms: &str) {
        let args = ["record-command", "--exit", "0", "--ms", ms];
        self.call(&[&args, who].concat(), line);
    }

    fn history(&self, name: &str) -> String {
        run(&self.host, &["log", name])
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

/// Another session of an AI, also started from the shell of the person. It has
/// nothing to do with the first one.
const SECOND_AI: &[&str] = &[
    "--by",
    "ai",
    "--tool",
    "some-agent",
    "--tool-session",
    "second",
];

/// The time since the command started, however slow the computer is.
const LONG: &str = "600000";

#[test]
fn two_commands_at_the_same_time_share_a_change() {
    for last in [AI, SECOND_AI] {
        let first = if last == AI { SECOND_AI } else { AI };
        let work = Work::new();
        work.add("f", "1");
        work.add("gone", "1");
        work.start(first, "sh deploy.sh");
        work.start(last, "make test");
        work.write("f", "2");
        fs::remove_file(work.path("gone")).unwrap();
        work.end(first, "sh deploy.sh");
        work.end(last, "make test");
        let mut changes = work.changes();
        changes.sort();
        assert_eq!(
            changes,
            [
                "make test | f: 1 -> 2",
                "make test | gone: 1 -> nothing",
                "sh deploy.sh | f: 1 -> 2",
                "sh deploy.sh | gone: 1 -> nothing",
            ]
        );
        let out = work.history("f");
        assert!(!out.contains("outside trops"), "{out}");
        assert_eq!(out.matches("during the command").count(), 1, "{out}");
        assert_contains(
            &out,
            "modified during the command  some-agent  sh deploy.sh\n",
        );
        assert_contains(&out, "the same change              some-agent  make test\n");

        let json = run(&work.host, &["log", "f", "--json", "--diff"]);
        let lines: Vec<Value> = json
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines.len(), 2, "{json}");
        let also = lines[1]["also"][0].as_str().unwrap();
        for id in [also, lines[1]["of"].as_str().unwrap()] {
            let shown = run(&work.host, &["show", id]);
            assert_contains(&shown, "/f (modified during the command");
            assert_contains(&shown, "+2");
        }
        let second = ["log", "f", "--session", also.split('-').next().unwrap()];
        assert_contains(&run(&work.host, &second), "make test");
        // Once added, once changed.
        let files = run(&work.host, &["files", "--json"]);
        assert_contains(&files, r#""changes":2"#);

        // Nothing is left for the next command.
        work.command("make", || {});
        assert_eq!(work.changes().len(), 4);
        work.command("make", || work.write("f", "3"));
        assert!(!work.history("f").contains("outside trops"));
    }
}

#[test]
fn several_changes_while_several_commands_run() {
    let work = Work::new();
    work.add("f", "1");
    work.start(AI, "sh a.sh");
    work.start(SECOND_AI, "sh b.sh");
    work.write("f", "2");
    work.end_after(AI, "sh a.sh", LONG);
    work.start(AI, "sh c.sh");
    work.write("f", "3");
    work.end_after(AI, "sh c.sh", "1");
    // Nobody else sees this one.
    work.write("f", "4");
    work.end_after(SECOND_AI, "sh b.sh", LONG);
    let mut changes = work.changes();
    changes.sort();
    assert_eq!(
        changes,
        [
            "sh a.sh | f: 1 -> 2",
            "sh b.sh | f: 1 -> 2",
            "sh b.sh | f: 2 -> 3",
            "sh b.sh | f: 3 -> 4",
            "sh c.sh | f: 2 -> 3",
        ]
    );
    let out = work.history("f");
    assert!(!out.contains("outside trops"), "{out}");
    assert_eq!(out.matches("the same change").count(), 2, "{out}");
    assert_eq!(out.matches("during the command").count(), 3, "{out}");
}

#[test]
fn a_change_that_only_one_of_them_saw_is_not_lost() {
    let work = Work::new();
    work.add("f", "1");
    // The second command starts after the change of the first one, which then
    // gets a part that nobody else has recorded.
    work.start(AI, "sh a.sh");
    work.write("f", "2");
    wait();
    work.start(SECOND_AI, "sh b.sh");
    work.write("f", "3");
    work.end_after(SECOND_AI, "sh b.sh", "5");
    work.end_after(AI, "sh a.sh", LONG);
    let mut changes = work.changes();
    changes.sort();
    assert_eq!(
        changes,
        [
            "sh a.sh | f: 1 -> 2",
            "sh a.sh | f: 2 -> 3",
            "sh b.sh | f: 2 -> 3",
        ]
    );
    let out = work.history("f");
    assert!(!out.contains("outside trops"), "{out}");
    // The last version is the one that is there.
    let check = work.call(&["files", "--check"], "");
    assert_eq!(text_of(&check), "");

    // The other way round: the one that started later ends last.
    work.start(AI, "sh c.sh");
    work.write("f", "4");
    wait();
    work.start(SECOND_AI, "sh d.sh");
    work.write("f", "5");
    // It had waited for a permission, so it ran for a shorter time.
    work.end_after(AI, "sh c.sh", "1");
    work.end_after(SECOND_AI, "sh d.sh", LONG);
    let changes = work.changes();
    assert!(
        changes.contains(&"sh c.sh | f: 3 -> 5".to_owned()),
        "{changes:?}"
    );
    assert!(
        changes.contains(&"sh d.sh | f: 4 -> 5".to_owned()),
        "{changes:?}"
    );
    let out = work.history("f");
    assert!(!out.contains("outside trops"), "{out}");
    assert_contains(&out, "the same change");
}

#[test]
fn a_change_with_the_name_of_the_file_is_left_out() {
    let work = Work::new();
    work.add("f", "1");
    work.start(SECOND_AI, "make");
    work.start(AI, "sh x.sh >f");
    work.write("f", "2");
    work.end_after(AI, "sh x.sh >f", "5");
    work.end_after(SECOND_AI, "make", LONG);
    assert_eq!(work.changes(), [] as [&str; 0]);

    // If it ends last, both have the change, but it is one.
    work.start(SECOND_AI, "make");
    work.start(AI, "sh x.sh >f");
    work.write("f", "3");
    work.end_after(SECOND_AI, "make", LONG);
    work.write("f", "4");
    work.end_after(AI, "sh x.sh >f", LONG);
    assert_eq!(work.changes(), ["make | f: 2 -> 3"]);
    let out = work.history("f");
    assert!(!out.contains("outside trops"), "{out}");
}

/// What an AI or a shell did belongs to them, also if they were started somewhere
/// else first.
#[test]
fn a_session_inside_of_the_command_is_left_out() {
    for inside in ["resumed", "deeper", "shell"] {
        let mut work = Work::new();
        work.add("f", "1");
        let first = work.session.clone();
        if inside == "resumed" {
            work.command("x", || {});
            work.start(SECOND_AI, "make");
            work.end(SECOND_AI, "make");
        }
        let on = |work: &Work, args: &[&str]| {
            let out = work.call(&[&["on", "--print-session"], args].concat(), "");
            text(&out.stdout).lines().next().unwrap().to_owned()
        };
        // Another shell, which is not inside of the first one.
        let mut host = work.host.command(TROPS);
        let out = host.args(["on", "--print-session"]).output().unwrap();
        let person = text(&out.stdout).trim().to_owned();
        assert_ne!(person, first);
        work.session.clone_from(&person);
        work.start(&[], "some-agent --resume");
        match inside {
            "resumed" => {
                work.start(SECOND_AI, "sh x.sh");
                work.write("f", "2");
                work.end(SECOND_AI, "sh x.sh");
            }
            "deeper" => {
                work.session = on(&work, SECOND_AI);
                work.session = on(&work, AI);
                work.command("sh x.sh", || work.write("f", "2"));
            }
            _ => {
                work.session = on(&work, &[]);
                work.command("sh x.sh", || work.write("f", "2"));
            }
        }
        work.session = person;
        work.end(&[], "some-agent --resume");
        assert_eq!(work.changes(), ["sh x.sh | f: 1 -> 2"], "{inside}");
    }
}

#[test]
fn many_commands_that_end_at_the_same_moment() {
    const COUNT: usize = 8;
    let work = Work::new();
    work.add("f", "1");
    work.add("g", "1");
    let names: Vec<String> = (0..COUNT).map(|number| format!("ai{number}")).collect();
    let who = |name| ["--by", "ai", "--tool", "some-agent", "--tool-session", name];
    for name in &names {
        work.start(&who(name), "make");
    }
    work.write("f", "2");
    work.write("g", "2");
    std::thread::scope(|scope| {
        for name in &names {
            let (work, who) = (&work, &who);
            scope.spawn(move || work.end(&who(name), "make"));
        }
    });
    let changes = work.changes();
    for name in ["f", "g"] {
        let line = format!("make | {name}: 1 -> 2");
        let found = changes.iter().filter(|change| **change == line);
        assert_eq!(found.count(), COUNT, "{changes:?}");
        let out = work.history(name);
        assert_eq!(out.matches("the same change").count(), COUNT - 1, "{out}");
        assert!(!out.contains("outside trops"), "{out}");
    }
    assert_eq!(changes.len(), 2 * COUNT);
}

/// Returns what trops said after each command.
fn run_all(work: &Work, lines: &[(&str, bool)]) -> Vec<String> {
    let mut said = Vec::new();
    for (number, (line, grows)) in lines.iter().enumerate() {
        work.start(&[], line);
        if *grows {
            let count = work.changes().len();
            work.write("f", &format!("{line} {number} {count}"));
        }
        let out = work.call(&["record-command", "--exit", "0"], line);
        said.push(text(&out.stderr));
    }
    said
}

#[test]
fn a_file_that_changes_all_the_time_is_left_out() {
    let work = Work::new();
    work.add("f", "1");
    let status = || text_of(&work.call(&["status", "--on"], ""));
    let said = run_all(&work, &[("make", true); 7]);
    assert_eq!(work.changes().len(), 5);
    assert_contains(&said[4], "/f seems to change all the time");
    assert_contains(&said[4], "trops add /");
    let others = [&said[..4], &said[5..]].concat();
    assert_eq!(others, [""; 6]);
    assert_contains(
        &status(),
        "Files:     1 changes all the time and is only checked",
    );

    // Also after the list was made again.
    for path in [work.list(), work.list()] {
        fs::remove_file(path).unwrap();
        run_all(&work, &[("make", true)]);
    }
    assert_eq!(work.changes().len(), 5);

    // A command that names it starts again, and so does the user.
    run_all(&work, &[("sh x.sh >f", true), ("make", true)]);
    assert_eq!(work.changes().len(), 6);
    assert!(!status().contains("Files:"));
    run_all(&work, &[("make", true); 9]);
    assert_eq!(work.changes().len(), 10);
    work.call(&["add", "f"], "");
    run_all(&work, &[("make", true); 9]);
    assert_eq!(work.changes().len(), 15);
}

#[test]
fn adding_a_file_that_is_as_it_was_looks_at_it_again() {
    let work = Work::new();
    work.add("f", "1");
    run_all(&work, &[("make", true); 5]);
    let out = text_of(&work.call(&["add", "f"], ""));
    assert_contains(&out, "looks at it around each command again");
    let out = text_of(&work.call(&["add", "f"], ""));
    assert_contains(&out, "has not changed since");
    run_all(&work, &[("make", true)]);
    assert_eq!(work.changes().len(), 6);
    assert!(!work.history("f").contains("outside trops"));
}

#[test]
fn a_script_that_is_run_often_is_still_looked_at() {
    let work = Work::new();
    work.add("f", "1");
    for _ in 0..8 {
        let said = run_all(
            &work,
            &[("sh deploy.sh", true), ("ls", false), ("make", false)],
        );
        assert_eq!(said, [""; 3]);
    }
    assert_eq!(work.changes().len(), 8);
    // The same from the logs alone.
    fs::remove_file(work.list()).unwrap();
    run_all(&work, &[("sh deploy.sh", true)]);
    assert_eq!(work.changes().len(), 9);

    // A log also grows between the commands, so short ones do not matter.
    let work = Work::new();
    work.add("f", "1");
    for number in 0..8 {
        work.write("f", &format!("between {number}"));
        run_all(&work, &[("make", false)]);
        work.write("f", &format!("again {number}"));
        run_all(&work, &[("make", true)]);
    }
    assert_eq!(work.changes().len(), 5);
}

#[test]
fn many_files_of_one_command_are_cut_in_the_table() {
    let work = Work::new();
    let names: Vec<String> = (0..12).map(|number| format!("f{number:02}")).collect();
    for name in &names {
        work.add(name, "1");
    }
    let change = |count: usize, content: &str| {
        for name in &names[..count] {
            work.write(name, content);
        }
    };
    work.command("git switch main", || change(10, "2"));
    let out = run(&work.host, &["log", "--limit", "1"]);
    assert_eq!(out.matches("during the command").count(), 10, "{out}");
    work.command("git switch main", || change(12, "3"));
    let out = run(&work.host, &["log", "--limit", "1"]);
    assert_eq!(out.matches("during the command").count(), 5, "{out}");
    let id = format!("{}-", work.session);
    let more = out.split("and 7 more files: trops show ").nth(1).unwrap();
    assert!(more.starts_with(&id), "{out}");
    let shown = run(
        &work.host,
        &["show", more.split_whitespace().next().unwrap()],
    );
    assert_eq!(shown.matches(" (modified during the command").count(), 12);
    let json = run(&work.host, &["log", "--limit", "1", "--json"]);
    assert_eq!(json.lines().count(), 13);
}

#[test]
fn a_shell_and_an_ai_tool_say_once_that_a_file_is_left_out() {
    for shell in SHELLS {
        let host = Host::new();
        let ran = host.shell(
            shell,
            "trops on
printf 'date >>f.log; echo x >>f.log' >x.sh; printf 1 >f.log
sh x.sh
sh x.sh
sh x.sh
sh x.sh
sh x.sh
sh x.sh
sh x.sh",
        );
        assert_eq!(changes(&host).len(), 5, "{shell}");
        assert_eq!(ran.err.matches("trops: ").count(), 1, "{}", ran.err);
        assert_contains(&ran.err, "/f.log seems to change all the time");
        assert!(!ran.err.contains("not fully recorded"), "{}", ran.err);
    }

    let work = Work::new();
    work.add("f", "1");
    for number in 0..7 {
        for event in ["PreToolUse", "PostToolUse"] {
            let json = json!({
                "session_id": "d0677bb8", "cwd": work.path(""), "hook_event_name": event,
                "tool_name": "Bash", "tool_use_id": format!("toolu_{number}"),
                "tool_input": {"command": "make"}, "tool_response": {"stdout": ""},
            });
            let out = text_of(&work.call(&["hook", "claude-code"], &json.to_string()));
            let is_fifth = number == 4 && event == "PostToolUse";
            assert_eq!(out.contains("systemMessage"), is_fifth, "{out}");
            work.write("f", &format!("{number}"));
        }
    }
    assert_eq!(work.changes().len(), 5);
}
