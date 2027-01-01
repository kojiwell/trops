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
const VERSIONS: &[(&str, &str)] = &[("0.1.0", "386da9b2c9799417c5505489563317b02c0fda53")];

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
