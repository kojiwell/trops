//! Sessions of AI tools.

mod common;

use std::fs;

use common::{Host, SHELLS, TROPS, assert_contains};
use jiff::{SignedDuration, Timestamp};
use trops::record::{Actor, Details, Record, Session};

struct Ran {
    out: String,
    err: String,
}

fn trops(host: &Host, session: Option<&str>, args: &[&str]) -> Ran {
    let mut command = host.command(TROPS);
    command.args(args);
    if let Some(session) = session {
        command.env("TROPS_SESSION", session);
    }
    let output = command.output().unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    Ran {
        out: text(output.stdout).trim_end().to_owned(),
        err: text(output.stderr),
    }
}

fn start(host: &Host, parent: Option<&str>, tool_session: &str) -> String {
    let args = [
        "on",
        "--by",
        "ai",
        "--tool",
        "some-agent",
        "--tool-session",
        tool_session,
        "--print-session",
    ];
    let ran = trops(host, parent, &args);
    assert_eq!(ran.err, "");
    ran.out
}

fn log(host: &Host, session: &str) -> Vec<Record> {
    let mut logs = host.logs().into_iter();
    logs.find(|log| log[0].id.session.to_string() == session)
        .unwrap()
}

fn session(record: &Record) -> &Session {
    match &record.details {
        Details::Session(session) => session,
        other => panic!("not a session: {other:?}"),
    }
}

#[test]
fn an_ai_gets_the_tags_of_its_parent_once() {
    let host = Host::new();
    host.setup(&["--workspace", "work"]);
    let human = trops(&host, None, &["on", "work", "--print-session"]).out;
    trops(&host, Some(&human), &["tag", "app#12"]);

    let ai = start(&host, Some(&human), "1234");

    // Another hook of the same session, and another session.
    assert_eq!(start(&host, Some(&human), "1234"), ai);
    assert_ne!(start(&host, Some(&human), "5678"), ai);
    trops(&host, Some(&human), &["tag", "app#13"]);
    trops(&host, Some(&ai), &["note", "a"]);
    trops(&host, Some(&ai), &["tag", "app#14"]);
    trops(&host, Some(&ai), &["note", "b", "--by", "ai"]);
    trops(&host, Some(&ai), &["tag", "x", "--id", &human]);
    trops(&host, Some(&human), &["note", "c"]);

    let records = log(&host, &ai);
    let first = session(&records[0]);
    assert_eq!(first.parent.as_ref().unwrap().to_string(), human);
    assert_eq!(first.workspace.as_deref(), Some("work"));
    let actor = Actor::Ai {
        tool: "some-agent".to_owned(),
    };
    assert_eq!(records.len(), 4);
    assert!(records.iter().all(|record| record.actor == actor));
    let tags: Vec<_> = records.iter().map(|record| record.tags.clone()).collect();
    assert_eq!(tags, [["app#12"], ["app#12"], ["app#14"], ["app#14"]]);

    let records = log(&host, &human);
    // The tag for the whole session was added to its own.
    assert_eq!(records[1].tags, ["app#13", "x"]);
    assert!(records.iter().all(|record| record.actor == Actor::Human));

    let status = trops(&host, Some(&ai), &["status"]).out;
    assert_contains(&status, "Recording: on\n");
    assert_contains(&status, "By:        AI (some-agent)\n");
    let by = |by| trops(&host, None, &["log", "--by", by]).out;
    assert_contains(&by("ai"), "(note) a");
    assert!(!by("ai").contains("(note) c"));
    assert_contains(&by("human"), "(note) c");
}

#[test]
fn an_ai_without_a_parent() {
    let host = Host::new();
    let ai = start(&host, None, "1234");
    let records = log(&host, &ai);
    assert_eq!(session(&records[0]).parent, None);
    assert_eq!(records[0].tags, [""; 0]);
}

/// Hooks of one tool can run at the same moment.
#[test]
fn there_is_one_session_even_at_the_same_time() {
    let host = Host::new();
    let ids: Vec<String> = std::thread::scope(|scope| {
        let hooks: Vec<_> = (0..8)
            .map(|_| scope.spawn(|| start(&host, None, "1234")))
            .collect();
        hooks.into_iter().map(|hook| hook.join().unwrap()).collect()
    });
    assert!(ids.iter().all(|id| *id == ids[0]), "{ids:?}");
    assert_eq!(host.logs().len(), 1);
}

/// Some tools type their commands into a shell.
#[test]
fn a_shell_of_an_ai() {
    for shell in SHELLS {
        let host = Host::new();
        let run = host.shell(shell, "trops on --by ai --tool some-agent\necho a");
        assert_contains(&run.out, "trops is on.");
        let log = host.logs().remove(0);
        assert!(
            matches!(&log[1].details, Details::Command(command) if command.command == "echo a")
        );
        assert!(matches!(&log[1].actor, Actor::Ai { tool } if tool == "some-agent"));
    }
}

#[test]
fn wrong_use_is_refused() {
    let host = Host::new();
    let human = trops(&host, None, &["on", "--print-session"]).out;
    let ran = trops(&host, Some(&human), &["note", "a", "--by", "ai"]);
    assert_contains(&ran.err, "this is the session of a person");
    for args in [
        &["on", "--by", "ai", "--print-session"] as &[&str],
        &["on", "--tool", "some-agent", "--print-session"],
        &["on", "--by", "ai", "--tool", " ", "--print-session"],
        &["on", "--tool-session", "1", "--print-session"],
    ] {
        let ran = trops(&host, None, args);
        assert_eq!(ran.out, "", "{args:?}");
        assert_ne!(ran.err, "");
    }
    assert_eq!(host.logs().len(), 1);
}

fn commands(host: &Host, session: &str) -> Vec<(String, i32, Option<u64>)> {
    log(host, session)
        .iter()
        .filter_map(|record| match &record.details {
            Details::Command(command) => Some((command.command.clone(), command.exit, command.ms)),
            _ => None,
        })
        .collect()
}

/// A hook as described in the book.
const HOOK: &[&str] = &["record-command", "--by", "ai", "--tool", "some-agent"];

#[test]
fn a_hook_records_commands() {
    let host = Host::new();
    let human = trops(&host, None, &["on", "--print-session"]).out;
    trops(&host, Some(&human), &["tag", "app#12"]);
    let hook = |args: &[&str]| {
        let ran = trops(&host, Some(&human), &[HOOK, args].concat());
        assert_eq!((&*ran.out, &*ran.err), ("", ""));
    };

    hook(&["--exit", "0", "--", "make test"]);
    hook(&[
        "--exit",
        "2",
        "--ms",
        "1500",
        "--",
        "login --password hunter2",
    ]);
    hook(&[
        "--exit",
        "-1",
        "--cwd",
        "/tmp",
        "--tool-session",
        "1234",
        "--",
        "-x",
    ]);

    assert_eq!(log(&host, &human).len(), 1);
    let ai = trops(&host, None, &["log", "--by", "ai", "--json"]).out;
    let ai: Vec<serde_json::Value> = ai
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(ai.len(), 3);
    assert!(ai.iter().all(|record| record["tags"][0] == "app#12"));
    // The order between the sessions does not matter here.
    let find = |line: &str| ai.iter().find(|record| record["command"] == line).unwrap();
    let make = find("make test");
    assert_eq!(make["actor"]["tool"], "some-agent");
    let home = host.home.path().canonicalize().unwrap();
    assert_eq!(make["cwd"], home.to_str().unwrap());
    assert_eq!(find("-x")["cwd"], "/tmp");
    let session = make["id"].as_str().unwrap().split_once('-').unwrap().0;
    assert_eq!(
        commands(&host, session),
        [
            ("make test".to_owned(), 0, None),
            ("login --password [masked]".to_owned(), 2, Some(1500)),
        ]
    );
    let other = start(&host, None, "1234");
    assert_eq!(commands(&host, &other), [("-x".to_owned(), -1, None)]);
    let first = &log(&host, &other)[0];
    assert_eq!(session_parent(first), human);
}

fn session_parent(record: &Record) -> String {
    session(record).parent.as_ref().unwrap().to_string()
}

#[test]
fn a_captured_command_is_recorded_once() {
    for time in [&[] as &[&str], &["--ms", "2000"]] {
        let host = Host::new();
        let ai = start(&host, None, "1234");
        let hook = |line: &str| {
            let args = [HOOK, time, &["--exit", "0", "--", line]].concat();
            assert_eq!(trops(&host, Some(&ai), &args).err, "");
        };
        trops(&host, Some(&ai), &["capture", "--", "echo", "kept"]);
        hook("trops capture -- echo kept");
        hook("make");

        let records = log(&host, &ai);
        assert_eq!(records.len(), 4, "{records:?}");
        let Details::Output(output) = &records[2].details else {
            panic!("not an output: {records:?}");
        };
        assert_eq!(output.of, records[1].id);
        let shown = trops(&host, None, &["show", "--output", &format!("{ai}-2")]).out;
        assert_contains(&shown, "\nkept");
    }
}

#[test]
fn a_command_from_the_input() {
    let host = Host::new();
    let ai = start(&host, None, "1234");
    let mut child = host
        .command(TROPS)
        .args(["record-command", "--exit", "0"])
        .env("TROPS_SESSION", &ai)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let line = b"echo a\necho b";
    std::io::Write::write_all(&mut child.stdin.take().unwrap(), line).unwrap();
    assert!(child.wait().unwrap().success());
    assert_eq!(commands(&host, &ai)[0].0, "echo a\necho b");
}

#[test]
fn a_hook_with_missing_information() {
    let host = Host::new();
    for (args, message) in [
        (&["--exit", "0", "--", "a"] as &[&str], "--tool"),
        (&["--tool", "x", "--", "a"], "--exit"),
        (
            &["--tool", "x", "--before", "--exit", "0", "--", "a"],
            "cannot be used with",
        ),
        (
            &["--tool", "x", "--exit", "0", "--", "a"],
            "the session is not known",
        ),
        (
            &[
                "--tool",
                "x",
                "--tool-session",
                "1",
                "--exit",
                "0",
                "--",
                " ",
            ],
            "the command is empty",
        ),
    ] {
        let ran = trops(
            &host,
            None,
            &[&["record-command", "--by", "ai"], args].concat(),
        );
        assert_contains(&ran.err, message);
    }
}

/// The changed files in the session of the AI: name, change, and diff.
fn files(host: &Host, ai: &str) -> Vec<(String, String, String)> {
    let numbers = log(host, ai).into_iter().filter_map(|record| {
        matches!(record.details, Details::File(_)).then(|| record.id.to_string())
    });
    numbers
        .map(|id| {
            let json = trops(host, None, &["show", "--json", &id]).out;
            let file: serde_json::Value = serde_json::from_str(&json).unwrap();
            let text = |name: &str| file[name].as_str().unwrap_or_default().to_owned();
            let path = text("path");
            let name = path.rsplit('/').next().unwrap().to_owned();
            (name, text("change"), text("diff"))
        })
        .collect()
}

fn file(name: &str, change: &str, diff: &str) -> (String, String, String) {
    (name.to_owned(), change.to_owned(), diff.to_owned())
}

#[test]
fn edits_without_a_command_are_recorded() {
    let host = Host::new();
    let ai = start(&host, None, "1234");
    let write = |name: &str, text: &str| std::fs::write(host.home.path().join(name), text).unwrap();
    let hook = |args: &[&str]| {
        let tool = ["record-file", "--by", "ai", "--tool", "some-agent"];
        let args = [&tool[..], &["--tool-session", "1234"], args].concat();
        assert_eq!(trops(&host, None, &args).err, "");
    };

    write("a", "one\n");
    write("b", "one\n");
    hook(&["a", "--before"]);
    hook(&["a"]);
    // Not made by the AI, so it is not part of the next diff.
    write("a", "outside\n");
    // Two edits at the same time, and a new file.
    hook(&["a", "--before"]);
    hook(&["b", "--before"]);
    hook(&["new", "--before"]);
    write("a", "outside\nedit\n");
    write("b", "two\n");
    write("new", "x\n");
    hook(&["b"]);
    hook(&["./a"]);
    hook(&["new"]);
    // A tool that can only call a hook afterwards.
    write("a", "outside\nagain\n");
    hook(&["a"]);

    assert_eq!(
        files(&host, &ai),
        [
            file("b", "modified", "@@ -1 +1 @@\n-one\n+two\n"),
            file("a", "modified", "@@ -1 +1,2 @@\n outside\n+edit\n"),
            file("new", "created", "@@ -0,0 +1 @@\n+x\n"),
            file(
                "a",
                "modified",
                "@@ -1,2 +1,2 @@\n outside\n-edit\n+again\n"
            ),
        ]
    );
    let table = trops(&host, None, &["log", "--by", "ai"]).out;
    assert_contains(&table, "(file)");
}

#[test]
fn files_of_commands_are_recorded() {
    let host = Host::new();
    let ai = start(&host, None, "1234");
    let home = host.home.path();
    let hook = |args: &[&str]| {
        let args = [HOOK, &["--tool-session", "1234"], args].concat();
        assert_eq!(trops(&host, None, &args).err, "");
    };
    // Two commands at the same time.
    hook(&["--before", "--", "echo a >f"]);
    hook(&["--before", "--", "echo b >g"]);
    std::fs::write(home.join("f"), "a\n").unwrap();
    std::fs::write(home.join("g"), "b\n").unwrap();
    hook(&["--exit", "0", "--", "echo a >f"]);
    hook(&["--exit", "0", "--", "echo b >g"]);
    // Without the first call, only the command is recorded.
    hook(&["--exit", "0", "--", "touch h"]);

    assert_eq!(
        files(&host, &ai),
        [
            file("f", "created", "@@ -0,0 +1 @@\n+a\n"),
            file("g", "created", "@@ -0,0 +1 @@\n+b\n"),
        ]
    );
    let records = log(&host, &ai);
    let Details::File(first) = &records[2].details else {
        panic!("not a file: {records:?}");
    };
    assert_eq!(first.of.as_ref(), Some(&records[1].id));
    assert_eq!(commands(&host, &ai).len(), 3);
}

/// The example at the start of the page "Human and AI work" in the book.
#[test]
fn a_person_helps_an_ai_that_is_stuck() {
    let host = Host::new();
    let first = trops(&host, None, &["on", "--print-session"]).out;
    trops(&host, Some(&first), &["tag", "app#12"]);
    let ai = start(&host, Some(&first), "1234");
    let hook = [HOOK, &["--exit", "1", "--", "some-tool status"]].concat();
    trops(&host, Some(&ai), &hook);
    let list = ["log", "--unread", "--limit", "20", "--json"];
    assert_eq!(trops(&host, Some(&ai), &list).out, "");

    let run = host.shell(
        "zsh",
        "trops on\ntrops tag app#12\ntrops capture -- echo port 8080 is taken",
    );
    assert_contains(&run.out, "port 8080 is taken");

    let new = trops(&host, Some(&ai), &list).out;
    let new: Vec<serde_json::Value> = new
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let kinds: Vec<_> = new.iter().map(|record| &record["kind"]).collect();
    assert_eq!(kinds, ["command", "output"]);
    let id = new[0]["id"].as_str().unwrap();
    let output = trops(&host, Some(&ai), &["show", id, "--output"]).out;
    assert_contains(&output, "\nport 8080 is taken");

    trops(
        &host,
        Some(&ai),
        &["note", "--by", "ai", "port 8080 is taken"],
    );
    let table = trops(&host, None, &["log", "--tag", "app#12"]).out;
    assert_contains(&table, "(note) port 8080 is taken");
    assert_eq!(trops(&host, Some(&ai), &list).out, "");
}

/// The skills must not teach options that do not exist.
#[test]
fn the_commands_in_the_skills_exist() {
    commands_exist("trops-records", 8);
    commands_exist("diagnose", 8);
}

fn commands_exist(skill: &str, at_least: usize) {
    let host = Host::new();
    let path = format!(
        "{}/integrations/claude-code/skills/{skill}/SKILL.md",
        env!("CARGO_MANIFEST_DIR")
    );
    let skill = std::fs::read_to_string(path).unwrap();
    let mut found = 0;
    for part in skill
        .split(['`', '\n'])
        .filter(|part| part.starts_with("trops "))
    {
        let words: Vec<&str> = part.split_whitespace().collect();
        let help = trops(&host, None, &[words[1], "--help"]).out;
        for option in words
            .iter()
            .filter(|word| word.starts_with("--") && word.len() > 2)
        {
            assert!(help.contains(option), "{option} is missing in: {part}");
            found += 1;
        }
    }
    assert!(found > at_least, "{skill}: {found}");
}

/// A person tags it from another terminal, without looking at the log.
#[test]
fn a_running_ai_is_found_and_tagged() {
    let host = Host::new();
    assert!(!trops(&host, None, &["status"]).out.contains("AI sessions"));
    let human = trops(&host, None, &["on", "--print-session"]).out;
    trops(&host, Some(&human), &["tag", "app#12"]);
    trops(&host, Some(&human), &["note", "look here"]);
    let ai = start(&host, None, "1");
    let args = [
        "record-command",
        "--by",
        "ai",
        "--tool",
        "some-agent",
        "--tool-session",
        "1",
        "--exit",
        "0",
        "--cwd",
        "/home/user1/app",
        "--",
        "make",
    ];
    trops(&host, None, &args);
    // It says that this is not the session of a person.
    let ran = trops(&host, Some(&ai), &["tag", "app#11"]);
    let expected = format!("New records of session {ai} (some-agent) get: app#11");
    assert_eq!((&*ran.out, &*ran.err), (&*expected, ""));

    let line = |status: &str| {
        let line = status.lines().find(|line| line.contains(&ai));
        let words = line.unwrap().split_whitespace().map(str::to_owned);
        words.collect::<Vec<_>>()
    };
    let status = trops(&host, Some(&human), &["status"]).out;
    let words = line(&status);
    assert_eq!(words[..2], [&*ai, "some-agent"]);
    assert_eq!(words[6..], ["app#11", "/home/user1/app"]);
    assert_contains(&status, "To tag one: trops tag --id <ID>");
    // Its own one is above the list already.
    let own = trops(&host, Some(&ai), &["status"]).out;
    assert!(!own.contains("AI sessions"), "{own}");

    let ran = trops(
        &host,
        Some(&human),
        &["tag", "--id", &ai, "app#12", "app#11"],
    );
    let expected = format!("Tagged session {ai} (some-agent, 2 records) with app#12, app#11.");
    assert_eq!((&*ran.out, &*ran.err), (&*expected, ""));
    // The AI has both tags now, also for what comes next.
    assert_eq!(
        trops(&host, Some(&ai), &["tag"]).out,
        "Tags: app#11, app#12"
    );
    let unread = trops(&host, Some(&ai), &["log", "--unread"]).out;
    assert_contains(&unread, "look here");
    trops(&host, Some(&ai), &["note", "seen"]);
    assert_eq!(log(&host, &ai).last().unwrap().tags, ["app#11", "app#12"]);
    // The person keeps the own tag.
    assert_eq!(trops(&host, Some(&human), &["tag"]).out, "Tags: app#12");

    // For another task, the tags are replaced like any others.
    trops(&host, Some(&ai), &["tag", "app#20"]);
    trops(&host, Some(&ai), &["note", "next task"]);
    let ran = trops(&host, Some(&ai), &["tag", "--clear"]);
    let expected = format!("New records of session {ai} (some-agent) get: no tags");
    assert_eq!((&*ran.out, &*ran.err), (&*expected, ""));
    trops(&host, Some(&ai), &["note", "no task"]);
    let shown = |tag: &str| trops(&host, None, &["log", "--session", &ai, "--tag", tag]).out;
    for tag in ["app#11", "app#12"] {
        let log = shown(tag);
        assert_contains(&log, "make");
        assert_contains(&log, "seen");
        assert!(!log.contains("task"), "{log}");
    }
    let log = shown("app#20");
    assert_contains(&log, "next task");
    assert!(!log.contains("make") && !log.contains("no task"), "{log}");
    trops(&host, Some(&ai), &["tag", "app#11", "app#12"]);

    let record = format!("{ai}-2");
    let ran = trops(&host, Some(&human), &["tag", "--id", &record, "x"]);
    assert_eq!(ran.out, format!("Tagged record {record} with x."));
    assert_eq!(
        trops(&host, Some(&ai), &["tag"]).out,
        "Tags: app#11, app#12"
    );
}

#[test]
fn only_recent_ai_sessions_are_listed() {
    let host = Host::new();
    let ids: Vec<String> = (0..7)
        .map(|number| start(&host, None, &number.to_string()))
        .collect();
    let set_time = |id: &str, hours: i64| {
        let path = host.dir().join(format!("live/{id}.jsonl"));
        let old = log(&host, id)[0].time;
        let new = Timestamp::now().round(jiff::Unit::Second).unwrap();
        let new = new - SignedDuration::from_hours(hours);
        let text = fs::read_to_string(&path).unwrap();
        fs::write(&path, text.replace(&old.to_string(), &new.to_string())).unwrap();
    };
    for (hours, id) in (1..).zip(&ids) {
        set_time(id, hours);
    }

    let status = trops(&host, None, &["status"]).out;
    let listed: Vec<&str> = status
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter(|word| ids.iter().any(|id| id == word))
        .collect();
    assert_eq!(listed, ids[..5]);
    assert_contains(&status, "2 older sessions are not shown.");

    for id in &ids[1..] {
        set_time(id, 13);
    }
    let status = trops(&host, None, &["status"]).out;
    assert_contains(&status, &ids[0]);
    assert!(
        !status.contains(&ids[1]) && !status.contains("not shown"),
        "{status}"
    );
}

#[test]
fn an_edit_has_the_directory_where_the_hook_was_called() {
    let host = Host::new();
    let ai = start(&host, None, "1234");
    let home = host.home.path().canonicalize().unwrap();
    for name in ["app", "other"] {
        fs::create_dir(home.join(name)).unwrap();
    }
    let file = home.join("f");
    let hook = |cwd: &str, more: &[&str]| {
        let mut command = host.command(TROPS);
        command.args(["record-file", "--by", "ai", "--tool", "some-agent"]);
        command.args(["--tool-session", "1234"]).args(more);
        let status = command.arg(&file).current_dir(home.join(cwd)).status();
        assert!(status.unwrap().success());
    };
    hook("app", &["--before"]);
    fs::write(&file, "one\n").unwrap();
    hook("other", &[]);
    fs::write(&file, "two\n").unwrap();
    hook("other", &[]);

    let found: Vec<_> = log(&host, &ai)
        .into_iter()
        .filter_map(|record| match record.details {
            Details::File(file) => file.cwd,
            _ => None,
        })
        .collect();
    let expected = ["app", "other"].map(|name| home.join(name).to_str().unwrap().to_owned());
    assert_eq!(found, expected);
}
