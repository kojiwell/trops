//! Requests to an AI tool: the marks in its log, and what is shown of them.

mod common;

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use common::{Host, TROPS, assert_contains, without_time};
use serde_json::{Value, json};
use trops::record::{Actor, Details, Record};

/// A session of Claude Code on a host.
struct Tool {
    host: Host,
    id: &'static str,
}

impl Tool {
    /// With a new setup, which keeps the first line of each request.
    fn new() -> Self {
        let host = Host::new();
        Self { host, id: "1" }
    }

    /// Set up by a version that did not know requests.
    fn from_before() -> Self {
        let tool = Self::new();
        let path = tool.host.dir().join("config.toml");
        let text = fs::read_to_string(&path).unwrap();
        let (before, requests) = text.split_once("[requests]\n").unwrap();
        assert_contains(requests, "\nfirst_line = true\n");
        fs::write(path, before).unwrap();
        tool
    }

    fn configure(&self, lines: &str) {
        let path = self.host.dir().join("config.toml");
        let text = fs::read_to_string(&path).unwrap();
        fs::write(path, format!("{text}\n{lines}")).unwrap();
    }

    /// Calls the script of the plugin. It says nothing, and it never fails.
    fn call(&self, event: &str, more: Value) {
        let mut json = json!({
            "session_id": self.id,
            "cwd": self.host.home.path(),
            "hook_event_name": event,
        });
        let more = more.as_object().unwrap().clone();
        json.as_object_mut().unwrap().extend(more);
        assert_eq!(hook(&self.host, &json.to_string()), "");
    }

    fn request(&self, prompt: &str) {
        self.call("UserPromptSubmit", json!({ "prompt": prompt }));
    }

    fn command(&self, line: &str, exit: i32) {
        let event = match exit {
            0 => "PostToolUse",
            _ => "PostToolUseFailure",
        };
        self.call(
            event,
            json!({
                "tool_name": "Bash",
                "tool_use_id": line,
                "tool_input": {"command": line},
                "error": format!("Exit code {exit}"),
            }),
        );
    }

    fn write(&self, name: &str) {
        let file = self.host.home.path().join(name);
        let json =
            json!({"tool_name": "Write", "tool_use_id": name, "tool_input": {"file_path": file}});
        self.call("PreToolUse", json.clone());
        let content = fs::read_to_string(&file).unwrap_or_default();
        fs::write(file, content + "a\n").unwrap();
        self.call("PostToolUse", json);
    }

    /// What this prints, and its messages.
    fn trops(&self, args: &[&str]) -> (String, String) {
        let output = self.host.command(TROPS).args(args).output().unwrap();
        let text = |bytes| String::from_utf8(bytes).unwrap();
        (text(output.stdout), text(output.stderr))
    }

    fn json(&self, args: &[&str]) -> Vec<Value> {
        let args = [&["log", "--requests", "--json"], args].concat();
        let (out, _) = self.trops(&args);
        out.lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn log(&self) -> Vec<Record> {
        let mut logs = self.host.logs();
        assert_eq!(logs.len(), 1);
        logs.remove(0)
    }

    fn texts(&self) -> Vec<Option<String>> {
        let records = self.log().into_iter();
        records
            .filter_map(|record| match record.details {
                Details::Request(request) => {
                    assert_eq!(record.actor, Actor::Human);
                    Some(request.text)
                }
                _ => None,
            })
            .collect()
    }
}

fn hook(host: &Host, json: &str) -> String {
    let script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("integrations/claude-code/hooks/record.sh");
    let mut command = host.command("sh");
    let bin = Path::new(TROPS).parent().unwrap().display();
    let path = format!("{bin}:{}", std::env::var("PATH").unwrap());
    command.arg(script).env("PATH", path);
    run(command, json)
}

fn run(mut command: Command, input: &str) -> String {
    let pipes = command.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut child = pipes.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input.as_bytes()).unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap()
}

/// Whether a file below the directory has this text in it.
fn is_anywhere(directory: &Path, text: &str) -> bool {
    fs::read_dir(directory).unwrap().any(|entry| {
        let path = entry.unwrap().path();
        if path.is_dir() {
            return is_anywhere(&path, text);
        }
        let content = fs::read(&path).unwrap();
        String::from_utf8_lossy(&content).contains(text)
    })
}

#[test]
fn a_request_is_everything_up_to_the_next_one() {
    let tool = Tool::new();
    tool.command("make early", 0);
    tool.request("Fix the port\nIt is wrong.");
    tool.command("ls", 0);
    tool.command("make", 2);
    tool.write("a");
    tool.write("b");
    tool.write("a");
    tool.request("Yes, go on");
    tool.request("Restart it with --password hunter2");
    tool.command("make install", 0);

    let session = tool.log()[0].id.session.to_string();
    let (out, err) = tool.trops(&["log", "--requests"]);
    let rows: Vec<&str> = out.lines().map(without_time).map(str::trim).collect();
    assert_eq!(
        rows[1..],
        [
            "3   2 (1 failed)  2      (request) Fix the port",
            "9   0             0      (request) Yes, go on",
            "10  1             0      (request) Restart it with --password [masked]",
        ],
        "{out}"
    );
    assert_contains(&out, "ID  COMMANDS      FILES  REQUEST\n");
    assert_eq!(err, "");

    let requests = tool.json(&[]);
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0]["kind"], "request");
    assert_eq!(requests[0]["id"], format!("{session}-3"));
    assert_eq!(requests[0]["through"], format!("{session}-8"));
    assert_eq!(requests[0]["text"], "Fix the port");
    assert_eq!(requests[0]["failed"], 1);
    // Enough for a short look, without the small ones.
    assert_eq!(requests[0]["first_commands"], json!(["make"]));
    let home = tool.host.home.path();
    assert_eq!(
        requests[0]["first_files"],
        json!([home.join("a"), home.join("b")])
    );
    assert!(requests[1].get("first_commands").is_none());
    assert_eq!(requests[1]["through"], format!("{session}-9"));
    assert_eq!(requests[2]["through"], format!("{session}-11"));

    let (out, _) = tool.trops(&["show", "3"]);
    for line in [
        "By:        human\n",
        "Request:   Fix the port\n",
        &format!("Through:   {session}-8\n"),
        "Commands:  2 (1 failed)\n",
        "Files:     2\n",
    ] {
        assert_contains(&out, line);
    }

    // The newest ones.
    assert_eq!(
        tool.json(&["--limit", "1"])[0]["id"],
        format!("{session}-10")
    );
    let (_, err) = tool.trops(&["log", "--requests", "--limit", "1"]);
    assert_eq!(
        err,
        "2 earlier requests are not shown. Use --limit <NUMBER> to see more.\n"
    );
}

#[test]
fn without_the_setting_the_text_is_kept_nowhere() {
    let tool = Tool::from_before();
    tool.request("Wombat");
    tool.command("make", 0);
    assert_eq!(tool.texts(), [None]);
    let (out, _) = tool.trops(&["log", "--requests"]);
    assert!(out.ends_with("  (request)\n"), "{out}");
    assert!(tool.json(&[])[0].get("text").is_none());
    let (out, _) = tool.trops(&["show", "2"]);
    assert_contains(&out, "Request:   (text not kept)\n");

    // Not in a message about a problem either.
    tool.call("UserPromptSubmit", json!({"prompt": ["Wombat"]}));
    assert!(!hook(&tool.host, r#"{"prompt": "Wombat", "#).contains("Wombat"));
    tool.configure("[requests]\nfirst_line = false\n");
    tool.request("Wombat");
    // If it is not clear what the settings say, nothing is kept.
    tool.configure("wrong");
    tool.request("Wombat");
    assert_eq!(tool.texts(), [None, None, None, None]);
    assert!(!is_anywhere(&tool.host.dir(), "Wombat"));
}

#[test]
fn only_the_first_line_is_kept_with_a_new_setup() {
    let tool = Tool::new();
    tool.request("Kangaroo\nWombat");
    let pasted = "<pasted_content id=\"5346\">\nWombat\n</pasted_content id=\"5346\">\n";
    tool.request(pasted);
    tool.request(&format!("{pasted}What is this?"));
    let texts = [Some("Kangaroo".into()), None, Some("What is this?".into())];
    assert_eq!(tool.texts(), texts);
    assert!(!is_anywhere(&tool.host.dir(), "Wombat"));
}

#[test]
fn a_long_line_is_masked_and_then_cut() {
    let tool = Tool::new();
    // The secret begins before the 200th character, and ends after it.
    let start = "ポートを直して ".repeat(23) + "あ --password ";
    assert!((185..200).contains(&start.chars().count()));
    let secret = "Wombat".repeat(10);
    tool.request(&format!("{start}{secret} とにかく動くようにして"));
    let text = tool.texts().remove(0).unwrap();
    assert_eq!(text.chars().count(), 201);
    assert!(text.starts_with(&start) && text.ends_with('…'), "{text}");
    assert!(!is_anywhere(&tool.host.dir(), "Wombat"));
    // The list has it as it was kept.
    assert_eq!(tool.json(&[])[0]["text"], text);
    assert_contains(&tool.trops(&["log", "--requests"]).0, &text);
}

#[test]
fn what_no_person_sent_is_not_a_request() {
    let tool = Tool::new();
    tool.request("<task-notification>\n<task-id>1</task-id>\n</task-notification>");
    tool.request("<agent-message from=\"1\">\nDone\n</agent-message>");
    tool.call(
        "UserPromptSubmit",
        json!({"prompt": "Do it", "agent_id": "1"}),
    );
    // Not even a session was started for it.
    assert!(tool.host.logs().is_empty());
    tool.request("Do it");
    assert_eq!(tool.texts(), [Some("Do it".into())]);
}

#[test]
fn a_problem_does_not_stop_the_request() {
    let tool = Tool::new();
    tool.request("Do it");
    let live = tool.host.dir().join("live");
    fs::rename(&live, tool.host.dir().join("moved")).unwrap();
    fs::write(&live, "").unwrap();
    tool.request("Do it");

    // Without a setup, nothing is started.
    let tool = Tool::new();
    fs::remove_dir_all(tool.host.dir()).unwrap();
    tool.request("Do it");
    assert!(!tool.host.dir().exists());
}

#[test]
fn without_its_words_a_request_is_only_in_its_own_list() {
    let tool = Tool::from_before();
    tool.command("make", 0);
    let session = tool.log()[0].id.session.to_string();
    let lists: [&[&str]; 6] = [
        &["log"],
        &["log", "--all", "--json"],
        &["log", "--markdown"],
        &["log", "--by", "human", "--all"],
        &["log", "--session", &session],
        &["log", "--limit", "1"],
    ];
    let before = lists.map(|args| tool.trops(args));
    tool.request("Do it");
    // Not even as something that is not shown.
    assert_eq!(lists.map(|args| tool.trops(args)), before);
}

#[test]
fn the_requests_of_all_sessions() {
    let mut tool = Tool::new();
    tool.request("Fix the port");
    tool.id = "2";
    tool.request("Test it");
    let list = |args: &[&str]| tool.trops(&[&["log", "--requests"], args].concat());
    let own = format!("{:?}", list(&[]));
    assert!(!own.contains("Fix the port"), "{own}");
    let all = format!("{:?}", list(&["--all"]));
    assert_contains(&all, "Fix the port");
    assert_contains(&all, "Test it");
}

#[test]
fn the_words_of_a_request_are_a_row_of_the_log() {
    let tool = Tool::new();
    tool.request("Fix the port");
    let session = tool.log()[0].id.session.to_string();
    tool.trops(&["tag", "--id", &session, "app#12"]);
    tool.command("make", 0);
    tool.write("a.txt");
    tool.request("<selection>\n");
    tool.request("Try it again");
    tool.command("make test", 2);

    // What is in each row, and the messages.
    let rows = |args: &[&str]| -> (Vec<String>, String) {
        let (out, err) = tool.trops(&[&["log", "--json"], args].concat());
        let rows = out.lines().map(|line| {
            let row: Value = serde_json::from_str(line).unwrap();
            let text = ["text", "command", "path"].map(|name| row[name].as_str());
            let text = text.into_iter().flatten().next().unwrap();
            let text = text.rsplit('/').next().unwrap();
            format!("{} {text}", row["kind"].as_str().unwrap())
        });
        (rows.collect(), err)
    };
    let all = [
        "request Fix the port",
        "command make",
        "file a.txt",
        "request Try it again",
        "command make test",
    ];
    for args in [
        &["--session", &session][..],
        &["--tag", "app#12"],
        &["--ssh", "--session", &session],
    ] {
        let (found, _) = rows(args);
        assert_eq!(found, all, "{args:?}");
    }
    assert_eq!(rows(&["--by", "human"]).0, [all[0], all[3]]);
    assert_eq!(rows(&["--by", "ai"]).0, [all[1], all[2], all[4]]);
    let (newest, err) = rows(&["--session", &session, "--limit", "2"]);
    assert_eq!(newest, all[3..]);
    assert_contains(&err, "3 earlier rows are not shown");

    for form in [&["log"][..], &["log", "--markdown"]] {
        let (out, err) = tool.trops(form);
        let lines: Vec<&str> = out
            .lines()
            .filter(|line| line.contains("(request)"))
            .collect();
        assert_eq!(lines.len(), 2, "{out}");
        assert_contains(lines[0], "(request) Fix the port");
        assert_contains(lines[1], "(request) Try it again");
        assert!(!err.contains("small"), "{err}");
    }
}

#[test]
fn a_request_is_not_unread_and_not_in_the_history_of_a_file() {
    let tool = Tool::new();
    tool.request("Fix the port");
    let session = tool.log()[0].id.session.to_string();
    tool.trops(&["tag", "--id", &session, "app#12"]);
    tool.command("make", 0);
    tool.write("a.txt");
    let file = tool.host.home.path().join("a.txt");
    let (history, _) = tool.trops(&["log", file.to_str().unwrap()]);
    assert_contains(&history, "created");
    assert!(!history.contains("(request)"), "{history}");

    // Another session with the same tag, as after `trops on --tag app#12`.
    let unread = || {
        let mut other = tool.host.command(TROPS);
        other.args(["log", "--unread", "--tag", "app#12"]);
        other.env("TROPS_SESSION", "reader");
        run(other, "")
    };
    let first = unread();
    assert_contains(&first, "make");
    assert!(!first.contains("(request)"), "{first}");
    tool.request("Yes, go on");
    assert_eq!(unread(), "");
}

#[test]
fn requests_by_tag_session_and_time() {
    let mut tool = Tool::new();
    tool.request("One");
    let first = tool.log()[0].id.session.to_string();
    // The AI sets the tag while it works on the request.
    tool.trops(&["tag", "--id", &format!("{first}-2"), "app#12"]);
    tool.id = "2";
    tool.request("Two");
    tool.command("make", 0);

    let texts = |args: &[&str]| -> Vec<Value> {
        let requests = tool.json(args).into_iter();
        requests.map(|mut request| request["text"].take()).collect()
    };
    assert_eq!(texts(&["--since", "1h"]), ["One", "Two"]);
    assert_eq!(texts(&["--since", "1h", "--until", "0m"]), ["One", "Two"]);
    assert_eq!(texts(&["--tag", "app#12"]), ["One"]);
    assert_eq!(texts(&["--session", &first]), ["One"]);
    assert_eq!(
        tool.json(&["--tag", "app#12"])[0]["tags"],
        json!(["app#12"])
    );
    let (out, err) = tool.trops(&["log", "--requests", "--tag", "app#13"]);
    assert_eq!(out, "");
    assert_eq!(err, "No requests to an AI tool were recorded there.\n");
}

#[test]
fn a_setup_again_does_not_turn_the_text_on_or_off() {
    let first_lines = |tool: &Tool| {
        tool.request("Wombat");
        tool.texts().pop().unwrap()
    };
    let message = "The first line of each request to an AI is kept";
    let off = "[requests]\nfirst_line = false\n";
    for (lines, text) in [("", None), (off, None)] {
        let tool = Tool::from_before();
        tool.configure(lines);
        let config = || fs::read(tool.host.dir().join("config.toml")).unwrap();
        let before = config();
        for args in [&["setup"][..], &["setup", "--workspace", "lab"]] {
            let (out, err) = tool.trops(args);
            assert!(!out.contains(message), "{out}");
            assert_eq!(err, "");
        }
        assert_eq!(config(), before);
        assert_eq!(first_lines(&tool), text);
        assert!(!is_anywhere(&tool.host.dir(), "Wombat"));
    }

    let tool = Tool::new();
    let (out, _) = tool.trops(&["setup"]);
    assert!(!out.contains(message), "{out}");
    assert_eq!(first_lines(&tool), Some("Wombat".into()));
}

#[test]
fn a_new_setup_says_that_the_text_is_kept() {
    let host = Host::new();
    fs::remove_dir_all(host.dir()).unwrap();
    let tool = Tool { host, id: "1" };
    let (out, _) = tool.trops(&["setup"]);
    let config = tool.host.dir().join("config.toml");
    assert_contains(
        &out,
        &format!("set first_line = false in {}.\n", config.display()),
    );
    tool.request("Fix the port");
    assert_eq!(tool.texts(), [Some("Fix the port".into())]);
}
