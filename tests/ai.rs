//! Sessions of AI tools.

mod common;

use common::{Host, SHELLS, TROPS, assert_contains};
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
    assert_eq!(records[1].tags, ["app#13"]);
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
