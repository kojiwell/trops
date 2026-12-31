//! The ready-made hooks, called as Claude Code calls them.

mod common;

use std::io::Write;
use std::path::PathBuf;
use std::process::Stdio;

use common::{Host, SHELLS, TROPS, assert_contains};
use serde_json::{Value, json};
use trops::record::{Actor, Details, Record};

struct Tool {
    host: Host,
    parent: Option<String>,
}

impl Tool {
    fn new() -> Self {
        let host = Host::new();
        Self { host, parent: None }
    }

    /// Runs the script of the plugin. Checks that it never fails.
    fn call(&self, event: &str, more: Value) -> String {
        let mut json = json!({
            "session_id": "d0677bb8",
            "transcript_path": "/x.jsonl",
            "cwd": self.host.home.path().canonicalize().unwrap(),
            "hook_event_name": event,
        });
        let more = more.as_object().unwrap().clone();
        json.as_object_mut().unwrap().extend(more);
        self.call_with(&json.to_string(), &[])
    }

    fn call_with(&self, json: &str, args: &[&str]) -> String {
        let mut command = self.host.command("sh");
        let bin = PathBuf::from(TROPS).parent().unwrap().to_owned();
        let path = std::env::var("PATH").unwrap();
        command
            .arg(plugin().join("hooks/record.sh"))
            .args(args)
            .env("PATH", format!("{}:{path}", bin.display()))
            .env("CLAUDE_ENV_FILE", self.host.home.path().join("env"));
        if let Some(parent) = &self.parent {
            command.env("TROPS_SESSION", parent);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(json.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap()
    }

    /// A command of the AI itself, with what Claude Code sets for it.
    fn run(&self, session: &str, more: &[(&str, &str)], args: &[&str]) -> String {
        let mut command = self.host.command(TROPS);
        command.args(args).env("CLAUDE_CODE_SESSION_ID", "d0677bb8");
        command.env("TROPS_SESSION", session);
        let output = command.envs(more.iter().copied()).output().unwrap();
        let text = |bytes| String::from_utf8(bytes).unwrap();
        text(output.stdout) + &text(output.stderr)
    }

    fn records(&self) -> Vec<Record> {
        let logs = self.host.logs().into_iter();
        let mut logs = logs.filter(|log| log[0].actor != Actor::Human);
        let log = logs.next().unwrap();
        assert!(logs.next().is_none());
        log
    }
}

fn plugin() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("integrations/claude-code")
}

fn bash(id: &str, command: &str) -> Value {
    json!({"tool_name": "Bash", "tool_use_id": id, "tool_input": {"command": command}})
}

fn with(mut json: Value, more: Value) -> Value {
    let more = more.as_object().unwrap().clone();
    json.as_object_mut().unwrap().extend(more);
    json
}

#[test]
fn commands() {
    let tool = Tool::new();
    let home = tool.host.home.path().canonicalize().unwrap();
    std::fs::create_dir(home.join("sub")).unwrap();
    let line = "cd sub && echo a >f && login --password hunter2";

    tool.call("PreToolUse", bash("1", line));
    std::fs::write(home.join("sub/f"), "a\n").unwrap();
    std::fs::write(home.join("f"), "").unwrap();
    // The directory is the one after the command.
    let after =
        json!({"cwd": home.join("sub"), "tool_response": {"stdout": ""}, "duration_ms": 56});
    assert_eq!(tool.call("PostToolUse", with(bash("1", line), after)), "");
    let failures = [
        json!({"error": "Exit code 3\nsome output", "is_interrupt": false}),
        json!({"error": "stopped", "is_interrupt": true}),
        json!({"error": "something else"}),
    ];
    for failure in failures {
        let call = with(bash("2", "x"), failure);
        assert_eq!(tool.call("PostToolUseFailure", call), "");
    }
    for response in [
        json!({"returnCodeInterpretation": "No matches found"}),
        json!({"backgroundTaskId": "b1"}),
    ] {
        let more = json!({"tool_response": response, "duration_ms": 10});
        tool.call("PostToolUse", with(bash("3", "y"), more));
    }

    let records = tool.records();
    let commands: Vec<_> = records
        .iter()
        .filter_map(|record| match &record.details {
            Details::Command(command) => Some((&*command.command, command.exit, command.ms)),
            _ => None,
        })
        .collect();
    let line = "cd sub && echo a >f && login --password [masked]";
    let expected = [
        (line, 0, Some(56)),
        ("x", 3, None),
        ("x", 130, None),
        ("x", 1, None),
        ("y", 1, Some(10)),
        ("y", 0, None),
    ];
    assert_eq!(commands, expected);
    let Details::Command(first) = &records[1].details else {
        panic!("not a command: {records:?}");
    };
    assert_eq!(first.cwd, home.to_str().unwrap());
    let id = &records[0].id.session;
    let kept = tool.host.dir().join(format!("state/before/{id}"));
    assert_eq!(std::fs::read_dir(kept).unwrap().count(), 0);
}

#[test]
fn edits() {
    let tool = Tool::new();
    let path = tool.host.home.path().canonicalize().unwrap().join("a.txt");
    let edit = json!({"tool_name": "Edit", "tool_input": {"file_path": path}});
    let write = json!({"tool_name": "Write", "tool_input": {"file_path": path, "content": "x"}});
    let notebook = json!({"tool_name": "NotebookEdit", "tool_input": {"notebook_path": path}});
    for (call, content) in [(write, "one\n"), (edit.clone(), "two\n"), (notebook, "3\n")] {
        assert_eq!(tool.call("PreToolUse", call.clone()), "");
        std::fs::write(&path, content).unwrap();
        assert_eq!(tool.call("PostToolUse", call), "");
    }
    assert_eq!(tool.call("PreToolUse", edit.clone()), "");
    assert_eq!(tool.call("PostToolUseFailure", edit), "");

    let changes: Vec<String> = tool.records()[1..]
        .iter()
        .map(|record| match &record.details {
            Details::File(file) => format!("{:?} {}", file.change, file.of.is_none()),
            other => panic!("not a file: {other:?}"),
        })
        .collect();
    assert_eq!(changes, ["Created true", "Modified true", "Modified true"]);
}

/// Files are often edited outside the project that the AI works in.
#[test]
fn an_edit_has_the_directory_that_the_tool_passes() {
    let tool = Tool::new();
    let home = tool.host.home.path().canonicalize().unwrap();
    let edit = |event: &str, name: &str, cwd: Value| {
        let input = json!({"file_path": home.join(name)});
        let call = json!({"tool_name": "Edit", "tool_input": input, "cwd": cwd});
        assert_eq!(tool.call(event, call), "");
    };
    let write = |name: &str, text: &str| std::fs::write(home.join(name), text).unwrap();

    // The directory of the edit is the one before it.
    edit("PreToolUse", "a", json!("/work/app"));
    write("a", "1\n");
    edit("PostToolUse", "a", json!("/work/other"));
    // Without a call before the edit.
    write("b", "1\n");
    edit("PostToolUse", "b", json!("/work/app"));
    // Nothing is made up when the tool does not say it.
    for cwd in [json!(null), json!("")] {
        edit("PreToolUse", "a", cwd.clone());
        write("a", &format!("{cwd}\n"));
        edit("PostToolUse", "a", cwd);
    }
    tool.call("PreToolUse", bash("1", "echo x >c"));
    write("c", "x\n");
    tool.call("PostToolUse", bash("1", "echo x >c"));

    let files: Vec<_> = tool
        .records()
        .into_iter()
        .filter_map(|record| match record.details {
            Details::File(file) => Some((file.of.is_some(), file.cwd)),
            _ => None,
        })
        .collect();
    let app = || Some("/work/app".to_owned());
    let expected = [
        (false, app()),
        (false, app()),
        (false, None),
        (false, None),
        // The command says it.
        (true, None),
    ];
    assert_eq!(files, expected);

    // The files of a command cannot be found without it.
    let call = with(bash("2", "make"), json!({"cwd": null}));
    assert_contains(&tool.call("PostToolUse", call), "in which directory");
}

#[test]
fn the_ai_works_in_its_own_session() {
    let mut tool = Tool::new();
    let on = tool
        .host
        .command(TROPS)
        .args(["on", "--print-session"])
        .output();
    let human = String::from_utf8(on.unwrap().stdout)
        .unwrap()
        .trim()
        .to_owned();
    tool.parent = Some(human.clone());

    // It starts again after `/compact`, for example.
    for source in ["startup", "compact"] {
        assert_eq!(tool.call("SessionStart", json!({"source": source})), "");
    }
    tool.call("PostToolUse", bash("1", "make"));

    let records = tool.records();
    assert_eq!(records.len(), 2);
    let Details::Session(session) = &records[0].details else {
        panic!("not a session: {records:?}");
    };
    assert_eq!(session.parent.as_ref().unwrap().to_string(), human);
    let env = std::fs::read_to_string(tool.host.home.path().join("env")).unwrap();
    let export = format!(
        "export TROPS_SESSION={}\nunset LC_TROPS\n",
        records[0].id.session
    );
    assert_eq!(env, export.repeat(2));
    // A person who is not in a session sees the own work, and that of the AI
    // that was started from there.
    let log = |args: &[&str]| {
        let mut log = tool.host.command(TROPS);
        let output = log.arg("log").args(args).output().unwrap();
        let text = |bytes| String::from_utf8(bytes).unwrap();
        (text(output.stdout), text(output.stderr))
    };
    let (table, message) = log(&[]);
    assert_contains(&table, "make");
    assert_contains(&message, &format!("the work of session {human} and"));
    assert_contains(&log(&["--session", &human]).1, "Nothing to show");
}

/// The plugin was enabled while Claude Code was already running.
#[test]
fn the_ai_finds_its_session_without_the_hook_at_the_start() {
    let mut tool = Tool::new();
    let human = tool
        .run("", &[], &["on", "--print-session"])
        .trim()
        .to_owned();

    // Nothing is started by a look, and the advice does not split the work.
    assert_contains(&tool.run(&human, &[], &["status"]), "off in this shell");
    let refused = tool.run(&human, &[], &["note", "a", "--by", "ai"]);
    assert_contains(&refused, "the plugin of trops is enabled");
    assert_contains(&refused, "--tool-session <id>");
    assert_eq!(tool.host.logs().len(), 1);

    tool.parent = Some(human.clone());
    tool.call("PreToolUse", bash("1", "trops tag 'app#12'"));
    let ai = tool.records()[0].id.session.to_string();
    for (session, tag) in [(&*human, "app#12"), ("", "app#13")] {
        tool.run(session, &[], &["tag", tag]);
        tool.run(session, &[], &["note", "found it", "--by", "ai"]);
        let status = tool.run(session, &[], &["status"]);
        assert_contains(&status, &format!("Session:   {ai}"));
        assert_contains(&status, "By:        AI (claude-code)");
        let notes = tool.records();
        let note = notes.last().unwrap();
        assert!(matches!(note.details, Details::Note(_)));
        assert_eq!(note.tags, [tag]);
    }
    assert_eq!(tool.host.logs().len(), 2);

    // The same variable in the shell of a person, and in another tool.
    let person = [("TROPS_NOT_FROM", "d0677bb8")];
    assert_contains(&tool.run(&human, &person, &["note", "mine"]), &human);
    assert_contains(&tool.run(&human, &person, &["tag"]), "No tags are set");
    let other = [
        "on",
        "--by",
        "ai",
        "--tool",
        "some-agent",
        "--print-session",
    ];
    let other = tool.run(&human, &[], &other).trim().to_owned();
    assert_contains(&tool.run(&other, &[], &["note", "other"]), &other);
}

/// For example in tmux that the AI has started.
#[test]
fn a_person_in_a_shell_that_comes_from_the_ai() {
    for shell in SHELLS {
        let tool = Tool::new();
        tool.call("PreToolUse", bash("1", "tmux"));
        let env = [("CLAUDE_CODE_SESSION_ID", "d0677bb8")];
        let lines = "trops on\ntrops tag 'app#12'\ntrops note mine\ntrops off\ntrops status";
        let run = tool.host.shell_with(shell, &env, lines);

        assert_contains(&run.out, "Recording: off in this shell");
        assert_eq!(tool.records().len(), 1, "{shell}");
        let logs = tool.host.logs();
        let person = logs.iter().find(|log| log[0].actor == Actor::Human);
        let note = |record: &&Record| matches!(record.details, Details::Note(_));
        let note = person.unwrap().iter().find(note).unwrap();
        assert_eq!(
            (&note.actor, &*note.tags),
            (&Actor::Human, &["app#12".to_owned()][..])
        );
    }
}

#[test]
fn problems_are_shown_but_never_stop_the_tool() {
    let tool = Tool::new();
    assert_contains(&tool.call_with("not json", &[]), "systemMessage");
    assert_eq!(
        tool.call_with(
            r#"{"session_id":"1","cwd":"/","hook_event_name":"New"}"#,
            &[]
        ),
        ""
    );

    // Not set up: said once, at the start.
    std::fs::remove_file(tool.host.dir().join("config.toml")).unwrap();
    let start = tool.call("SessionStart", json!({}));
    let start: Value = serde_json::from_str(&start).unwrap();
    assert_contains(
        start["systemMessage"].as_str().unwrap(),
        "trops could not record",
    );
    assert_eq!(tool.call("PostToolUse", bash("1", "make")), "");

    // Not installed, and too old.
    for (trops, args, message) in [
        (None, &["start"][..], "trops is not installed"),
        (None, &[], ""),
        (Some("exit 2"), &["start"], ""),
    ] {
        let bin = tempfile::TempDir::new().unwrap();
        if let Some(script) = trops {
            use std::os::unix::fs::PermissionsExt;
            let path = bin.path().join("trops");
            std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&path, PermissionsExt::from_mode(0o755)).unwrap();
        }
        let output = tool
            .host
            .command("/bin/sh")
            .arg(plugin().join("hooks/record.sh"))
            .args(args)
            .env("PATH", bin.path())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_contains(&String::from_utf8(output.stdout).unwrap(), message);
    }
}

#[test]
fn the_plugin_is_complete() {
    let read =
        |path: PathBuf| -> Value { serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap() };
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let market = read(root.join(".claude-plugin/marketplace.json"));
    let source = market["plugins"][0]["source"].as_str().unwrap();
    assert_eq!(
        root.join(source).canonicalize().unwrap(),
        plugin().canonicalize().unwrap()
    );
    let manifest = read(plugin().join(".claude-plugin/plugin.json"));
    assert_eq!(manifest["name"], market["plugins"][0]["name"]);
    let hooks = read(plugin().join("hooks/hooks.json"));
    let events: Vec<_> = hooks["hooks"].as_object().unwrap().keys().collect();
    assert_eq!(
        events,
        [
            "PostToolUse",
            "PostToolUseFailure",
            "PreToolUse",
            "SessionStart",
            "UserPromptSubmit"
        ]
    );
}
