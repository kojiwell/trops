//! The ready-made hooks and plugin for Antigravity.

mod common;

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Stdio;

use common::{Host, SHELLS, TROPS, assert_contains};
use semver::Version;
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use tempfile::TempDir;
use trops::plugin::{OLDEST_ANTIGRAVITY_PLUGIN, UPDATE_ANTIGRAVITY_PLUGIN, UPDATE_TROPS};
use trops::record::{Actor, Details, HowFound, Record};

/// Every version of the Antigravity plugin, with a hash of its files.
///
/// Add a line for each change. Do not change the lines of earlier versions.
const VERSIONS: &[(&str, &str)] = &[
    ("0.1.0", "386da9b2c9799417c5505489563317b02c0fda53"),
    ("0.1.1", "59b462f315c371e8ce88f01d8eed0345076c2e8b"),
];

struct Tool {
    host: Host,
    parent: Option<String>,
}

impl Tool {
    fn new() -> Self {
        let host = Host::new();
        Self { host, parent: None }
    }

    fn call(&self, event: &str, args: &[&str], more: Value) -> Value {
        let mut json = json!({
            "conversationId": "conv-1",
            "rootConversationId": "conv-1",
            "cwd": self.host.home.path().canonicalize().unwrap(),
            "hookEventName": event,
        });
        let more = more.as_object().unwrap().clone();
        json.as_object_mut().unwrap().extend(more);
        let out = self.call_raw(&json.to_string(), args);
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("not valid json ({e}): {out:?}"))
    }

    fn call_raw(&self, json: &str, args: &[&str]) -> String {
        let mut command = self.host.command("sh");
        let bin = PathBuf::from(TROPS).parent().unwrap().to_owned();
        let path = std::env::var("PATH").unwrap();
        command
            .current_dir(plugin())
            .arg("./scripts/record.sh")
            .args(args)
            .env("PATH", format!("{}:{path}", bin.display()))
            .env("PLUGIN_ROOT", plugin());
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

    /// A command of the AI itself, with what Antigravity sets for it.
    fn run(&self, session: &str, more: &[(&str, &str)], args: &[&str]) -> String {
        let mut command = self.host.command(TROPS);
        command
            .args(args)
            .env("ANTIGRAVITY_CONVERSATION_ID", "conv-1");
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
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("integrations/antigravity")
}

fn run_cmd(id: &str, command: &str) -> Value {
    json!({
        "toolCall": {
            "id": id,
            "name": "run_command",
            "args": { "CommandLine": command }
        }
    })
}

fn with(mut json: Value, more: Value) -> Value {
    let more = more.as_object().unwrap().clone();
    json.as_object_mut().unwrap().extend(more);
    json
}

fn injected_message(output: &Value) -> Option<&str> {
    output["injectSteps"][0]["systemMessage"]["systemMessage"].as_str()
}

#[test]
fn commands() {
    let tool = Tool::new();
    let home = tool.host.home.path().canonicalize().unwrap();
    fs::create_dir(home.join("sub")).unwrap();
    let line = "cd sub && echo a >f && login --password hunter2";

    assert_eq!(
        tool.call("PreToolUse", &["pre"], run_cmd("1", line)),
        json!({"decision": "allow"})
    );
    fs::write(home.join("sub/f"), "a\n").unwrap();
    fs::write(home.join("f"), "").unwrap();
    let after = json!({
        "cwd": home.join("sub"),
        "result": "Command exited with code 0.\n\nCommand output:\n",
        "error": ""
    });
    assert_eq!(
        tool.call("PostToolUse", &[], with(run_cmd("1", line), after)),
        json!({})
    );

    let cases = [
        (
            "2",
            "x",
            json!({"result": "Command exited with code 3.\n\nCommand output:\nerr\n"}),
        ),
        ("3", "x", json!({"error": "exit status 7"})),
        ("4", "x", json!({"error": "command canceled by user"})),
        ("5", "x", json!({"error": "something else"})),
        (
            "6",
            "y",
            json!({
                "toolCall": {
                    "id": "6",
                    "name": "run_command",
                    "args": { "CommandLine": "y", "IsDaemon": true }
                },
                "result": "Command is running in the background."
            }),
        ),
        (
            "7",
            "y",
            json!({"result": "Tool is running as a background task with task id: t1\n"}),
        ),
        // Unreadable or changed result text must not silently become exit 0.
        ("8", "z", json!({"result": "Command timed out after 30s"})),
        ("9", "z", json!({"result": "Command interrupted by user"})),
        (
            "10",
            "z",
            json!({"result": "Unexpected format without a code"}),
        ),
        ("11", "z", json!({"result": "", "error": ""})),
        (
            "12",
            "z",
            json!({"result": "Command exited with code 0.", "error": "tool failed"}),
        ),
    ];
    for (id, cmd, extra) in cases {
        let payload = with(run_cmd(id, cmd), extra);
        assert_eq!(tool.call("PostToolUse", &[], payload), json!({}));
    }

    let records = tool.records();
    let commands: Vec<_> = records
        .iter()
        .filter_map(|record| match &record.details {
            Details::Command(command) => Some((&*command.command, command.exit)),
            _ => None,
        })
        .collect();
    let masked = "cd sub && echo a >f && login --password [masked]";
    assert_eq!(
        commands,
        [
            (masked, 0),
            ("x", 3),
            ("x", 7),
            ("x", 130),
            ("x", 1),
            ("y", 0),
            ("y", 0),
            ("z", 1),
            ("z", 130),
            ("z", 1),
            ("z", 1),
            ("z", 1),
        ]
    );
    let Details::Command(first) = &records[1].details else {
        panic!("not a command: {records:?}");
    };
    assert_eq!(first.cwd, home.to_str().unwrap());
    let id = &records[0].id.session;
    let kept = tool.host.dir().join(format!("state/before/{id}"));
    assert_eq!(fs::read_dir(kept).unwrap().count(), 0);
}

#[test]
fn edits() {
    let tool = Tool::new();
    let home = tool.host.home.path().canonicalize().unwrap();
    let path = home.join("a.txt");
    let write_call = json!({
        "toolCall": {
            "id": "1",
            "name": "write_file",
            "args": { "Path": path, "Content": "one\n" }
        }
    });
    let edit_call = json!({
        "toolCall": {
            "id": "2",
            "name": "edit_file",
            "args": { "Path": path, "Target": "one", "Replacement": "two" }
        }
    });

    assert_eq!(
        tool.call("PreToolUse", &["pre"], write_call.clone()),
        json!({"decision": "allow"})
    );
    fs::write(&path, "one\n").unwrap();
    assert_eq!(tool.call("PostToolUse", &[], write_call), json!({}));

    assert_eq!(
        tool.call("PreToolUse", &["pre"], edit_call.clone()),
        json!({"decision": "allow"})
    );
    fs::write(&path, "two\n").unwrap();
    assert_eq!(tool.call("PostToolUse", &[], edit_call.clone()), json!({}));

    // Failed edit that changed nothing is not recorded.
    assert_eq!(
        tool.call("PreToolUse", &["pre"], edit_call.clone()),
        json!({"decision": "allow"})
    );
    assert_eq!(
        tool.call(
            "PostToolUse",
            &[],
            with(edit_call, json!({"error": "target not found"}))
        ),
        json!({})
    );

    let changes: Vec<String> = tool.records()[1..]
        .iter()
        .map(|record| match &record.details {
            Details::File(file) => format!("{:?} {}", file.change, file.of.is_none()),
            other => panic!("not a file: {other:?}"),
        })
        .collect();
    assert_eq!(changes, ["Created true", "Modified true"]);
}

#[test]
fn files_changed_by_a_script_during_a_command() {
    let tool = Tool::new();
    let home = tool.host.home.path().canonicalize().unwrap();
    let known = home.join("app.conf");
    let untracked = home.join("new.txt");

    // Record `app.conf` once so trops knows about it before the script runs.
    let write_call = json!({
        "toolCall": {
            "id": "w1",
            "name": "write_file",
            "args": { "Path": known, "Content": "port = 8080\n" }
        }
    });
    assert_eq!(
        tool.call("PreToolUse", &["pre"], write_call.clone()),
        json!({"decision": "allow"})
    );
    fs::write(&known, "port = 8080\n").unwrap();
    assert_eq!(tool.call("PostToolUse", &[], write_call), json!({}));

    // Run a script that does not name `app.conf` on the command line.
    let script_cmd = run_cmd("c1", "sh deploy.sh");
    assert_eq!(
        tool.call("PreToolUse", &["pre"], script_cmd.clone()),
        json!({"decision": "allow"})
    );
    fs::write(&known, "port = 9090\n").unwrap();
    fs::write(&untracked, "brand new\n").unwrap();
    let after = with(
        script_cmd,
        json!({"result": "Command exited with code 0.\n\nNo output from the command.", "error": ""}),
    );
    assert_eq!(tool.call("PostToolUse", &[], after), json!({}));

    let records = tool.records();
    let cmd_record = records
        .iter()
        .find(|record| matches!(&record.details, Details::Command(cmd) if cmd.command == "sh deploy.sh"))
        .unwrap();
    let during_files: Vec<_> = records
        .iter()
        .filter_map(|record| match &record.details {
            Details::File(file) if file.of.as_ref() == Some(&cmd_record.id) => Some(file),
            _ => None,
        })
        .collect();
    assert_eq!(during_files.len(), 1);
    assert_eq!(during_files[0].path, known.to_str().unwrap());
    assert_eq!(during_files[0].found, Some(HowFound::During));

    // `trops show` and `trops log --json` expose the "during" mark.
    let show = tool
        .host
        .command(TROPS)
        .args(["show", &cmd_record.id.to_string()])
        .output()
        .unwrap();
    assert!(show.status.success());
    assert_contains(
        &String::from_utf8(show.stdout).unwrap(),
        "(modified during the command",
    );
    let log_json = tool
        .host
        .command(TROPS)
        .args(["log", "-a", "--json"])
        .output()
        .unwrap();
    assert!(log_json.status.success());
    assert_contains(
        &String::from_utf8(log_json.stdout).unwrap(),
        r#""found":"during""#,
    );
}

#[test]
fn errors_and_messages_after_start_are_shown_once_and_in_status() {
    let tool = Tool::new();
    let home = tool.host.home.path().canonicalize().unwrap();
    let status_err = || {
        let output = tool.host.command(TROPS).arg("status").output().unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stderr).unwrap()
    };

    // 1. An error after SessionStart (missing cwd on PostToolUse) is kept in state/.
    assert_eq!(tool.call("SessionStart", &["start"], json!({})), json!({}));
    assert_eq!(
        tool.call(
            "PostToolUse",
            &[],
            with(run_cmd("e1", "make"), json!({"cwd": null}))
        ),
        json!({})
    );
    assert!(
        tool.host
            .dir()
            .join("state/antigravity-notice.json")
            .exists()
    );
    assert_contains(&status_err(), "in which directory");

    // A second error overwrites the earlier one so only the last is kept.
    let raw = tool.call_raw("not json", &[]);
    assert_eq!(serde_json::from_str::<Value>(&raw).unwrap(), json!({}));
    assert_contains(&status_err(), "cannot understand the call of the hook");

    // The next PreInvocation shows it once without stopping or failing the turn.
    let shown = tool.call(
        "PreInvocation",
        &[],
        json!({"invocationNum": 1, "lastUserInput": "Go on"}),
    );
    assert_contains(
        injected_message(&shown).unwrap(),
        "cannot understand the call of the hook",
    );
    assert_contains(
        shown["injectSteps"][0]["systemMessage"]["metadata"]["user_markdown"]
            .as_str()
            .unwrap(),
        "cannot understand the call of the hook",
    );
    assert!(shown.get("terminationBehavior").is_none());
    assert!(shown["injectSteps"][0].get("errorMessage").is_none());

    // Subsequent PreInvocation does not repeat it, while `trops status` still shows it.
    assert_eq!(
        tool.call(
            "PreInvocation",
            &[],
            json!({"invocationNum": 2, "lastUserInput": "Go on"}),
        ),
        json!({})
    );
    assert_contains(&status_err(), "cannot understand the call of the hook");

    // A fresh SessionStart clears the already-shown notice.
    assert_eq!(tool.call("SessionStart", &["start"], json!({})), json!({}));
    assert_eq!(status_err(), "");

    // 2. A message returned by `call.record()` (busy file notice) is also kept,
    // shown once on PreInvocation, and shown in `trops status`.
    let busy = home.join("busy.log");
    let write_call = json!({
        "toolCall": {
            "id": "b0",
            "name": "write_file",
            "args": { "Path": busy, "Content": "start\n" }
        }
    });
    assert_eq!(
        tool.call("PreToolUse", &["pre"], write_call.clone()),
        json!({"decision": "allow"})
    );
    fs::write(&busy, "start\n").unwrap();
    assert_eq!(tool.call("PostToolUse", &[], write_call), json!({}));

    for n in 0..5 {
        let cmd = run_cmd(&format!("busy-{n}"), "make");
        assert_eq!(
            tool.call("PreToolUse", &["pre"], cmd.clone()),
            json!({"decision": "allow"})
        );
        fs::write(&busy, format!("line {n}\n")).unwrap();
        let after = with(cmd, json!({"result": "Command exited with code 0.\n"}));
        assert_eq!(tool.call("PostToolUse", &[], after), json!({}));
    }
    assert_contains(&status_err(), "busy.log seems to change all the time");
    let busy_shown = tool.call(
        "PreInvocation",
        &[],
        json!({"invocationNum": 0, "lastUserInput": "Next"}),
    );
    assert_contains(
        injected_message(&busy_shown).unwrap(),
        "busy.log seems to change all the time",
    );
    assert_eq!(
        tool.call(
            "PreInvocation",
            &[],
            json!({"invocationNum": 1, "lastUserInput": "Next"}),
        ),
        json!({})
    );
}

#[test]
fn nested_ai_tools_choose_the_inner_tool() {
    let call_hook = |host: &Host, tool_name: &str, env: &[(&str, &str)], payload: Value| {
        let mut cmd = host.command(TROPS);
        cmd.args(["hook", tool_name])
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(payload.to_string().as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
    };
    let run_trops = |host: &Host, env: &[(&str, &str)], args: &[&str]| {
        let output = host
            .command(TROPS)
            .args(args)
            .envs(env.iter().copied())
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap() + &String::from_utf8(output.stderr).unwrap()
    };

    // Direction A: Claude Code -> Antigravity (outer AI's TROPS_SESSION is set too).
    let host_a = Host::new();
    let home_a = host_a.home.path().canonicalize().unwrap();
    call_hook(
        &host_a,
        "claude-code",
        &[],
        json!({"session_id": "claude-outer", "cwd": home_a, "hook_event_name": "SessionStart"}),
    );
    let claude_a = host_a.logs()[0][0].id.session.to_string();
    call_hook(
        &host_a,
        "antigravity",
        &[
            ("CLAUDE_CODE_SESSION_ID", "claude-outer"),
            ("TROPS_SESSION", &claude_a),
        ],
        json!({
            "conversationId": "agy-inner",
            "rootConversationId": "agy-inner",
            "cwd": home_a,
            "hookEventName": "SessionStart"
        }),
    );
    let agy_a = host_a
        .logs()
        .into_iter()
        .find(|log| {
            log[0].actor
                == Actor::Ai {
                    tool: "antigravity".into(),
                }
        })
        .unwrap()[0]
        .id
        .session
        .to_string();
    let nested_env_a = [
        ("CLAUDE_CODE_SESSION_ID", "claude-outer"),
        ("ANTIGRAVITY_CONVERSATION_ID", "agy-inner"),
        ("TROPS_SESSION", &claude_a),
    ];
    let status_a = run_trops(&host_a, &nested_env_a, &["status"]);
    assert_contains(&status_a, &format!("Session:   {agy_a}"));
    assert_contains(&status_a, "By:        AI (antigravity)");
    run_trops(&host_a, &nested_env_a, &["note", "--by", "ai", "inner agy"]);
    let agy_log_a = host_a
        .logs()
        .into_iter()
        .find(|log| log[0].id.session.to_string() == agy_a)
        .unwrap();
    assert!(
        agy_log_a
            .iter()
            .any(|r| matches!(&r.details, Details::Note(n) if n.text == "inner agy"))
    );

    // Direction B: Antigravity -> Claude Code (with TROPS_SESSION empty or outer AI's).
    let host_b = Host::new();
    let home_b = host_b.home.path().canonicalize().unwrap();
    call_hook(
        &host_b,
        "antigravity",
        &[],
        json!({
            "conversationId": "agy-outer",
            "rootConversationId": "agy-outer",
            "cwd": home_b,
            "hookEventName": "SessionStart"
        }),
    );
    let agy_b = host_b.logs()[0][0].id.session.to_string();
    call_hook(
        &host_b,
        "claude-code",
        &[
            ("ANTIGRAVITY_CONVERSATION_ID", "agy-outer"),
            ("TROPS_SESSION", &agy_b),
        ],
        json!({"session_id": "claude-inner", "cwd": home_b, "hook_event_name": "SessionStart"}),
    );
    let claude_b = host_b
        .logs()
        .into_iter()
        .find(|log| {
            log[0].actor
                == Actor::Ai {
                    tool: "claude-code".into(),
                }
        })
        .unwrap()[0]
        .id
        .session
        .to_string();
    for outer_session in ["", &*agy_b] {
        let nested_env_b = [
            ("ANTIGRAVITY_CONVERSATION_ID", "agy-outer"),
            ("CLAUDE_CODE_SESSION_ID", "claude-inner"),
            ("TROPS_SESSION", outer_session),
        ];
        let status_b = run_trops(&host_b, &nested_env_b, &["status"]);
        assert_contains(&status_b, &format!("Session:   {claude_b}"));
        assert_contains(&status_b, "By:        AI (claude-code)");
        run_trops(
            &host_b,
            &nested_env_b,
            &["note", "--by", "ai", "inner claude"],
        );
    }
    let claude_log_b = host_b
        .logs()
        .into_iter()
        .find(|log| log[0].id.session.to_string() == claude_b)
        .unwrap();
    let claude_notes = claude_log_b
        .iter()
        .filter(|r| matches!(&r.details, Details::Note(n) if n.text == "inner claude"))
        .count();
    assert_eq!(claude_notes, 2);

    // A human shell opened inside nested Claude Code + Antigravity stays separate
    // from both AI tools (`__trops_start` in src/shell/common.sh).
    for shell in SHELLS {
        let env = [
            ("CLAUDE_CODE_SESSION_ID", "claude-outer"),
            ("ANTIGRAVITY_CONVERSATION_ID", "agy-inner"),
            ("TROPS_SESSION", &claude_a),
        ];
        let lines = "trops on\ntrops note 'human in nested ai'\ntrops off\ntrops status";
        let run = host_a.shell_with(shell, &env, lines);
        assert_contains(&run.out, "Recording: off in this shell");
    }
    let human_notes = host_a
        .logs()
        .into_iter()
        .filter(|log| log[0].actor == Actor::Human)
        .flat_map(|log| log.into_iter())
        .filter(|r| matches!(&r.details, Details::Note(n) if n.text == "human in nested ai"))
        .count();
    assert_eq!(human_notes, SHELLS.len());
}

#[test]
fn request_state_uses_random_salt_and_hides_prompt() {
    let tool = Tool::new();
    let config_path = tool.host.dir().join("config.toml");
    let config = fs::read_to_string(&config_path)
        .unwrap()
        .replace("first_line = true", "first_line = false");
    fs::write(&config_path, config).unwrap();

    let secret_prompt = "sensitive-project-prompt-42";
    let mut unsalted_sha1 = Sha1::new();
    unsalted_sha1.update(secret_prompt.as_bytes());
    let unsalted_sha1_hex: String = unsalted_sha1
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let git_blob = trops::git::blob_id(secret_prompt.as_bytes());

    for conv in ["conv-salt-a", "conv-salt-b"] {
        assert_eq!(
            tool.call(
                "PreInvocation",
                &[],
                json!({
                    "conversationId": conv,
                    "rootConversationId": conv,
                    "invocationNum": 0,
                    "lastUserInput": secret_prompt
                })
            ),
            json!({})
        );
    }
    // Same prompt again within conv-salt-a (invocationNum 1) is still deduplicated.
    assert_eq!(
        tool.call(
            "PreInvocation",
            &[],
            json!({
                "conversationId": "conv-salt-a",
                "rootConversationId": "conv-salt-a",
                "invocationNum": 1,
                "lastUserInput": secret_prompt
            })
        ),
        json!({})
    );

    let logs = tool.host.logs();
    assert_eq!(logs.len(), 2);
    let mut states = Vec::new();
    for log in &logs {
        let requests: Vec<_> = log
            .iter()
            .filter_map(|r| match &r.details {
                Details::Request(req) => Some(&req.text),
                _ => None,
            })
            .collect();
        assert_eq!(requests, [&None]);
        let state = fs::read_to_string(
            tool.host
                .dir()
                .join(format!("state/requests/{}", log[0].id.session)),
        )
        .unwrap();
        assert!(!state.contains(secret_prompt), "{state}");
        assert!(!state.contains(&unsalted_sha1_hex), "{state}");
        assert!(!state.contains(&git_blob), "{state}");
        states.push(state);
    }
    // Different random salts per session mean identical prompts produce different state files.
    assert_ne!(states[0], states[1]);
}

#[test]
fn requests_and_subagents() {
    let tool = Tool::new();
    // Turn 1: invocation 0 records, invocation 1 with same prompt is skipped.
    assert_eq!(
        tool.call(
            "PreInvocation",
            &[],
            json!({"invocationNum": 0, "lastUserInput": "Fix the bug --token secret123"})
        ),
        json!({})
    );
    assert_eq!(
        tool.call(
            "PreInvocation",
            &[],
            json!({"invocationNum": 1, "lastUserInput": "Fix the bug --token secret123"})
        ),
        json!({})
    );
    // Turn 2: same prompt on a new turn (invocationNum 0) records again.
    assert_eq!(
        tool.call(
            "PreInvocation",
            &[],
            json!({"invocationNum": 0, "lastUserInput": "yes"})
        ),
        json!({})
    );
    assert_eq!(
        tool.call(
            "PreInvocation",
            &[],
            json!({"invocationNum": 0, "lastUserInput": "yes"})
        ),
        json!({})
    );
    // Subagent PreInvocation does not record a request, but its tool calls join
    // the root conversation's session.
    assert_eq!(
        tool.call(
            "PreInvocation",
            &[],
            json!({
                "conversationId": "sub-1",
                "rootConversationId": "conv-1",
                "invocationNum": 0,
                "lastUserInput": "Subagent task"
            })
        ),
        json!({})
    );
    assert_eq!(
        tool.call(
            "PostToolUse",
            &[],
            with(
                run_cmd("s1", "echo from-sub"),
                json!({
                    "conversationId": "sub-1",
                    "rootConversationId": "conv-1",
                    "result": "Command exited with code 0.\n"
                })
            )
        ),
        json!({})
    );

    let records = tool.records();
    let requests: Vec<_> = records
        .iter()
        .filter_map(|record| match &record.details {
            Details::Request(request) => Some(request.text.as_deref()),
            _ => None,
        })
        .collect();
    assert_eq!(
        requests,
        [
            Some("Fix the bug --token [masked]"),
            Some("yes"),
            Some("yes"),
        ]
    );
    assert!(records.iter().any(|record| matches!(
        &record.details,
        Details::Command(cmd) if cmd.command == "echo from-sub"
    )));
}

#[test]
fn the_ai_works_in_its_own_session_and_around_us() {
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

    assert_eq!(tool.call("SessionStart", &["start"], json!({})), json!({}));
    assert!(
        tool.host
            .dir()
            .join("state/plugin-antigravity.json")
            .exists()
    );

    let ai = tool.records()[0].id.session.to_string();
    let Details::Session(session) = &tool.records()[0].details else {
        panic!("not a session");
    };
    assert_eq!(session.parent.as_ref().unwrap().to_string(), human);

    // Commands run inside Antigravity find its session even when parent TROPS_SESSION is set.
    for (session_env, tag) in [(&*human, "app#12"), ("", "app#13")] {
        tool.run(session_env, &[], &["tag", tag]);
        tool.run(session_env, &[], &["note", "found it", "--by", "ai"]);
        let status = tool.run(session_env, &[], &["status"]);
        assert_contains(&status, &format!("Session:   {ai}"));
        assert_contains(&status, "By:        AI (antigravity)");
    }

    // Subagent commands with ANTIGRAVITY_SOURCE_METADATA resolve to the root session.
    let sub_meta = r#"{"conversationId":"sub-1","rootConversationId":"conv-1"}"#;
    let mut cmd = tool.host.command(TROPS);
    let out = cmd
        .arg("status")
        .env("ANTIGRAVITY_CONVERSATION_ID", "sub-1")
        .env("ANTIGRAVITY_SOURCE_METADATA", sub_meta)
        .output()
        .unwrap();
    let status = String::from_utf8(out.stdout).unwrap();
    assert_contains(&status, &format!("Session:   {ai}"));

    // A person in a shell that comes from Antigravity stays separate.
    for shell in SHELLS {
        let env = [("ANTIGRAVITY_CONVERSATION_ID", "conv-1")];
        let lines = "trops on\ntrops tag 'app#99'\ntrops note mine\ntrops off\ntrops status";
        let run = tool.host.shell_with(shell, &env, lines);
        assert_contains(&run.out, "Recording: off in this shell");
    }
    let logs = tool.host.logs();
    let person_notes = logs
        .iter()
        .filter(|log| log[0].actor == Actor::Human)
        .flat_map(|log| log.iter())
        .filter(|record| matches!(&record.details, Details::Note(note) if note.text == "mine"))
        .count();
    assert_eq!(person_notes, SHELLS.len());
}

#[test]
fn problems_never_stop_the_tool_and_versions_are_checked() {
    let tool = Tool::new();
    // Broken JSON still exits 0 and returns valid JSON.
    let out = tool.call_raw("not json", &[]);
    assert_eq!(serde_json::from_str::<Value>(&out).unwrap(), json!({}));

    // Not set up: said once on SessionStart, silent pass-through afterwards.
    fs::remove_file(tool.host.dir().join("config.toml")).unwrap();
    let start = tool.call("SessionStart", &["start"], json!({}));
    assert_contains(
        injected_message(&start).unwrap(),
        "trops could not record this",
    );
    assert_eq!(
        tool.call("PreToolUse", &["pre"], run_cmd("1", "make")),
        json!({"decision": "allow"})
    );
    assert_eq!(
        tool.call("PostToolUse", &[], run_cmd("1", "make")),
        json!({})
    );

    // Missing or older trops binary.
    for (trops_script, args, expected_decision, expected_msg) in [
        (None, &["start"][..], None, Some("trops is not installed")),
        (None, &["pre"], Some("allow"), None),
        (None, &[], None, None),
        (Some("exit 2"), &["start"], None, Some(UPDATE_TROPS)),
        (Some("exit 2"), &["pre"], Some("allow"), None),
    ] {
        let bin = TempDir::new().unwrap();
        if let Some(script) = trops_script {
            let path = bin.path().join("trops");
            fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
            fs::set_permissions(&path, PermissionsExt::from_mode(0o755)).unwrap();
        }
        let output = tool
            .host
            .command("/bin/sh")
            .current_dir(plugin())
            .arg("./scripts/record.sh")
            .args(args)
            .env("PATH", bin.path())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(output.status.success());
        let json: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(json["decision"].as_str(), expected_decision);
        if let Some(msg) = expected_msg {
            assert_contains(injected_message(&json).unwrap(), msg);
        }
    }

    // Plugin version check via trops hook antigravity and trops status.
    let host = Host::new();
    let run_hook = |env: &[(&str, &str)]| {
        let mut cmd = host.command(TROPS);
        cmd.args(["hook", "antigravity"])
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        let payload = json!({
            "conversationId": "c1",
            "cwd": "/",
            "hookEventName": "SessionStart"
        });
        child
            .stdin
            .take()
            .unwrap()
            .write_all(payload.to_string().as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let status_err = || {
        let output = host.command(TROPS).arg("status").output().unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stderr).unwrap()
    };

    let old_plugin = run_hook(&[("PLUGIN_ROOT", "/plugin")]);
    assert_contains(
        injected_message(&old_plugin).unwrap(),
        UPDATE_ANTIGRAVITY_PLUGIN,
    );
    assert_contains(&status_err(), UPDATE_ANTIGRAVITY_PLUGIN);

    let old_trops = run_hook(&[
        ("TROPS_PLUGIN_VERSION", "99.0.0"),
        ("TROPS_PLUGIN_NEEDS", "99.0.0"),
    ]);
    assert_contains(injected_message(&old_trops).unwrap(), UPDATE_TROPS);
    assert_contains(&status_err(), UPDATE_TROPS);

    let ok = run_hook(&[
        ("PLUGIN_ROOT", "/plugin"),
        ("TROPS_PLUGIN_VERSION", OLDEST_ANTIGRAVITY_PLUGIN),
    ]);
    assert_eq!(ok, json!({}));
    assert_eq!(status_err(), "");
}

#[test]
fn the_plugin_is_complete_and_versioned() {
    let manifest: Value =
        serde_json::from_slice(&fs::read(plugin().join("plugin.json")).unwrap()).unwrap();
    assert_eq!(manifest["name"], "trops");
    let logo = manifest["logo"].as_str().unwrap();
    assert!(plugin().join(logo).exists());

    let hooks: Value =
        serde_json::from_slice(&fs::read(plugin().join("hooks.json")).unwrap()).unwrap();
    let mut events: Vec<_> = hooks["trops"].as_object().unwrap().keys().collect();
    events.sort();
    assert_eq!(
        events,
        ["PostToolUse", "PreInvocation", "PreToolUse", "SessionStart"]
    );

    let version = manifest["version"].as_str().unwrap().to_owned();
    assert_eq!(script_value("TROPS_PLUGIN_VERSION"), version);
    let needs = parse(&script_value("TROPS_PLUGIN_NEEDS"));
    assert!(needs <= parse(env!("CARGO_PKG_VERSION")));

    let hash = hash(&version);
    let (last, last_hash) = *VERSIONS.last().unwrap();
    assert!(
        (&*version, &*hash) == (last, last_hash),
        "The plugin in integrations/antigravity has changed since version {last}.
1. Raise the version in integrations/antigravity/plugin.json and in scripts/record.sh, if this change has not done so yet. It is {version} now.
2. Add this line at the end of VERSIONS in tests/antigravity.rs, with the new version:
    (\"{version}\", \"{hash}\"),
3. If trops does not work with an older plugin any more, also raise OLDEST_ANTIGRAVITY_PLUGIN in src/plugin.rs."
    );
    let versions: Vec<Version> = VERSIONS.iter().map(|(text, _)| parse(text)).collect();
    assert!(versions.is_sorted_by(|a, b| a < b), "{versions:?}");
    assert!(parse(OLDEST_ANTIGRAVITY_PLUGIN) <= parse(&version));

    let readme = include_str!("../README.md");
    assert_contains(readme, UPDATE_ANTIGRAVITY_PLUGIN);
}

#[test]
fn the_commands_in_the_antigravity_skills_exist() {
    let host = Host::new();
    for (skill, at_least) in [
        ("trops-records", 8),
        ("trops-explain", 4),
        ("trops-diagnose", 8),
        ("trops-requests", 4),
    ] {
        let path = plugin().join(format!("skills/{skill}/SKILL.md"));
        let text = fs::read_to_string(path).unwrap();
        let mut found = 0;
        for part in text
            .split(['`', '\n'])
            .filter(|part| part.starts_with("trops "))
        {
            let words: Vec<&str> = part.split_whitespace().collect();
            let output = host
                .command(TROPS)
                .args([words[1], "--help"])
                .output()
                .unwrap();
            let help = String::from_utf8(output.stdout).unwrap();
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
}

fn parse(version: &str) -> Version {
    Version::parse(version).unwrap()
}

fn script_value(name: &str) -> String {
    let script = fs::read_to_string(plugin().join("scripts/record.sh")).unwrap();
    let start = format!("export {name}=");
    let mut values = script.lines().filter_map(|line| line.strip_prefix(&start));
    values.next().unwrap().to_owned()
}

fn hash(version: &str) -> String {
    let root = plugin();
    let places = ["\"version\": \"", "export TROPS_PLUGIN_VERSION="];
    let mut files = Vec::new();
    let mut directories = vec![root.clone()];
    while let Some(directory) = directories.pop() {
        for entry in fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap();
            if path.is_dir() {
                directories.push(path);
            } else if name != "README.md" && name != ".DS_Store" {
                files.push(path);
            }
        }
    }
    files.sort();
    let mut hash = Sha1::new();
    for path in files {
        let name = path.strip_prefix(&root).unwrap().to_str().unwrap();
        let mut text = fs::read_to_string(&path).unwrap();
        for place in places {
            text = text.replace(&format!("{place}{version}"), place);
        }
        hash.update(format!("{name}\n{}\n{text}", text.len()));
    }
    let bytes = hash.finalize();
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
