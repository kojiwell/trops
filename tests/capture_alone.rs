//! `trops capture` where no hook records the command, and where one does.

mod common;

use std::fs;
use std::process::Output;

use common::{Host, SHELLS, Screen, TROPS, assert_contains, commands, lines};
use trops::record::{Change, Details, Record};

fn run(host: &Host, env: &[(&str, &str)], args: &[&str]) -> Output {
    let mut command = host.command(TROPS);
    command.args(args).envs(env.iter().copied());
    command.output().unwrap()
}

fn session(host: &Host, args: &[&str]) -> String {
    let args = [&["on", "--print-session"], args].concat();
    let id = String::from_utf8(run(host, &[], &args).stdout).unwrap();
    id.trim().to_owned()
}

fn err(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// The commands that have an output, in the order of the outputs.
fn with_output(records: &[Record]) -> Vec<String> {
    let line = |id| {
        let record = records.iter().find(|record| record.id == id);
        match &record.unwrap().details {
            Details::Command(command) => command.command.clone(),
            other => panic!("not a command: {other:?}"),
        }
    };
    let outputs = records.iter().filter_map(|record| match &record.details {
        Details::Output(output) => Some(line(output.of.clone())),
        _ => None,
    });
    outputs.collect()
}

fn script(host: &Host, name: &str, text: &str) {
    use std::os::unix::fs::PermissionsExt;
    let path = host.home.path().join(name);
    fs::write(&path, format!("#!/bin/sh\n{text}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
}

const AI: &[&str] = &[
    "--by",
    "ai",
    "--tool",
    "some-agent",
    "--tool-session",
    "1234",
];

#[test]
fn without_a_hook_it_writes_the_record() {
    for who in [&[] as &[&str], AI] {
        let host = Host::new();
        let id = session(&host, who);
        let env = [("TROPS_SESSION", &*id)];
        fs::write(host.home.path().join("f"), "one\n").unwrap();

        let code = "sleep 0.3; echo two > f; echo 'it is' --password hunter2; exit 3";
        let ran = run(&host, &env, &["capture", "--", "sh", "-c", code, "f"]);

        assert_eq!(ran.status.code(), Some(3));
        assert_eq!(err(&ran), "");
        assert_eq!(ran.stdout, b"it is --password hunter2\n");
        let records = host.logs().remove(0);
        assert_eq!(records.len(), 4, "{records:?}");
        let Details::Command(command) = &records[1].details else {
            panic!("not a command: {records:?}");
        };
        assert_contains(&command.command, "trops capture -- sh -c 'sleep 0.3; ");
        assert_contains(&command.command, "--password [masked]");
        assert_eq!(command.exit, 3);
        assert!((300..20_000).contains(&command.ms.unwrap()), "{command:?}");
        let home = host.home.path().canonicalize().unwrap();
        assert_eq!(command.cwd, home.to_str().unwrap());
        let Details::File(file) = &records[2].details else {
            panic!("not a file: {records:?}");
        };
        assert_eq!(file.change, Change::Modified);
        assert_eq!(file.of.as_ref(), Some(&records[1].id));
        assert_eq!(with_output(&records).len(), 1);
        assert!(
            records
                .iter()
                .all(|record| record.actor == records[0].actor)
        );
        let shown = run(&host, &[], &["show", "--output", &format!("{id}-2")]);
        let shown = String::from_utf8(shown.stdout).unwrap();
        assert_contains(&shown, "it is --password [masked]\n");
        // Nothing is left for a later command.
        assert!(!host.dir().join("state/output").join(&id).exists());
        let before = fs::read_dir(host.dir().join("state/before").join(&id));
        assert_eq!(before.unwrap().count(), 0);
    }
}

#[test]
fn a_program_that_is_missing_is_recorded_too() {
    let host = Host::new();
    let id = session(&host, &[]);
    let env = [("TROPS_SESSION", &*id)];
    let ran = run(&host, &env, &["capture", "no-such-program", "it's"]);
    assert_eq!(ran.status.code(), Some(127));
    let command = commands(&host).remove(0);
    assert_eq!(
        command.command,
        r"trops capture -- no-such-program 'it'\''s'"
    );
    assert_eq!(command.exit, 127);
}

#[test]
fn if_it_cannot_record_it_says_so() {
    let host = Host::new();
    // A session of another host.
    let env = [("TROPS_SESSION", "k7m2q9x4")];
    let ran = run(
        &host,
        &env,
        &["capture", "--", "sh", "-c", "echo a; exit 3"],
    );
    assert_eq!(ran.status.code(), Some(3));
    assert_eq!(ran.stdout, b"a\n");
    assert_contains(&err(&ran), "trops: this command was not recorded: ");
}

/// As over SSH. The hooks of such a shell never run, also after `trops on`.
#[test]
fn a_shell_that_only_runs_one_line() {
    for (shell, flags) in [
        ("sh", "-c"),
        ("bash", "-c"),
        ("bash", "-ic"),
        ("zsh", "-ic"),
    ] {
        let host = Host::new();
        let start = if shell == "sh" || flags == "-c" {
            format!("TROPS_SESSION=$('{TROPS}' on --print-session); export TROPS_SESSION")
        } else {
            format!("eval \"$('{TROPS}' shell-init {shell})\"; trops on")
        };
        let line = format!("{start}; '{TROPS}' capture echo a | '{TROPS}' capture cat; ./script");
        script(&host, "script", &format!("'{TROPS}' capture -- echo b"));
        let output = host.command(shell).args([flags, &line]).output().unwrap();
        let mut found = lines(&host);
        // The two sides of a pipe end at the same time.
        found.sort();
        assert_eq!(
            found,
            ["cat", "echo a", "echo b"].map(|line| format!("trops capture -- {line}")),
            "{shell} {flags}: {}",
            err(&output)
        );
        assert_eq!(with_output(&host.logs()[0]).len(), 3);
    }
}

/// Waits for a program in the background, however busy the computer is.
const UNTIL_ENDED: &str = "until [ -e ended ]; do sleep 0.1; done";

/// Everything below a line of a recording shell belongs to that line.
#[test]
fn below_a_shell_that_records() {
    for shell in SHELLS {
        let host = Host::new();
        script(&host, "script", &format!("'{TROPS}' capture -- echo a"));
        let typed = [
            // Without a space, and the first line of the session.
            "./script".to_owned(),
            format!("sh -c '\"{TROPS}\" capture -- echo b'"),
            "(trops capture -- echo c)".to_owned(),
            "trops capture -- echo d | trops capture -- cat".to_owned(),
            // The inner one has a terminal of its own in a real terminal.
            "trops capture -- ./script".to_owned(),
            // The parent has ended, but not the line.
            format!(
                "(sh -c 'sleep 0.3; \"{TROPS}\" capture -- echo e; : >ended' &); {UNTIL_ENDED}"
            ),
        ];
        let run = host.shell(shell, &format!("trops on\n{}", typed.join("\n")));
        assert_eq!(lines(&host), typed, "{shell}: {}", run.err);
        let of = [0, 1, 2, 3, 3, 4, 4, 5].map(|index| typed[index].clone());
        assert_eq!(with_output(&host.logs()[0]), of, "{shell}");
    }
}

#[test]
fn below_a_shell_in_a_terminal() {
    for shell in SHELLS {
        let host = Host::new();
        script(&host, "script", &format!("'{TROPS}' capture -- echo a"));
        let mut screen = common::terminal(&host, shell);
        screen.type_keys("trops capture -- ./script\n");
        screen.wait_for("ready> ");
        screen.type_keys("exit\n");
        screen.child.wait().unwrap();
        assert_eq!(lines(&host)[0], "trops capture -- ./script");
        assert_eq!(with_output(&host.logs()[0]).len(), 2);
        assert!(!lines(&host).iter().any(|line| line.contains("echo a")));
    }
}

/// tmux goes on after the line that started it, and its windows have the
/// variables of that shell.
#[test]
fn in_another_terminal_it_writes_the_record() {
    for shell in SHELLS {
        let host = Host::new();
        let new_terminal =
            "use POSIX; fork and exit; sleep 1; setsid; system @ARGV; open F, q(>ended)";
        let start = format!("perl -e '{new_terminal}' '{TROPS}' capture -- echo a");
        host.shell(shell, &format!("trops on\n{start}\n{UNTIL_ENDED}"));
        let mut found = lines(&host);
        found.sort();
        let mut expected = [&start, UNTIL_ENDED, "trops capture -- echo a"];
        expected.sort_unstable();
        assert_eq!(found, expected, "{shell}");
        assert_eq!(with_output(&host.logs()[0]), ["trops capture -- echo a"]);
    }
}

/// What the shell keeps out of its history stays out, also as the first line.
#[test]
fn a_hidden_line_stays_hidden() {
    for (shell, option) in [
        ("zsh", "setopt hist_ignore_space"),
        ("bash", "HISTCONTROL=ignorespace"),
    ] {
        let host = Host::new();
        let typed = format!("{option}\ntrops on\n trops capture -- echo hidden\necho b");
        let run = host.shell(shell, &typed);
        assert_contains(&run.out, "hidden\n");
        assert_eq!(lines(&host), ["echo b"], "{shell}");
    }
}

/// The functions of a shell stay as they were when trops is updated.
#[test]
fn a_shell_from_before_an_update() {
    for shell in SHELLS {
        let host = Host::new();
        let init = host.command(TROPS).args(["shell-init", shell]).output();
        let init = String::from_utf8(init.unwrap().stdout).unwrap();
        let old = init
            .replace(" --shell \"$$\"", "")
            .replace("[ -z \"${__trops_is_known-}\" ] || return", "return");
        assert!(!old.contains("--shell") && old.len() + 40 < init.len());
        fs::write(host.home.path().join("init"), old).unwrap();
        let mut command = host.command(shell);
        command.args(match shell {
            "zsh" => &["-f", "-i"] as &[&str],
            _ => &["--norc", "--noprofile", "-i"],
        });
        command.env("TERM", "xterm").env("PS1", "ready> ");
        let mut screen = Screen::new(command);
        screen.wait_for("ready> ");
        for line in [". ./init; trops on", "trops capture -- echo a", "pwd"] {
            screen.type_keys(&format!("{line}\n"));
            screen.wait_for("ready> ");
        }
        screen.type_keys("exit\n");
        screen.child.wait().unwrap();
        assert_eq!(lines(&host)[..2], ["trops capture -- echo a", "pwd"]);
        assert_eq!(
            with_output(&host.logs()[0]),
            ["trops capture -- echo a"],
            "{shell}"
        );
    }
}

/// A hook that is only called after a command cannot tell about itself before.
#[test]
fn an_ai_tool_with_a_hook_records_once() {
    let compound = "cd / && trops capture -- echo a | cat".to_owned();
    let simple = "trops capture -- echo \"a b\"".to_owned();
    for (line, has_before) in [(&compound, true), (&simple, true), (&simple, false)] {
        let host = Host::new();
        let id = session(&host, AI);
        let env = [("TROPS_SESSION", &*id)];
        let hook = |args: &[&str], line: &str| {
            let args = [&["record-command"], args, &["--", line]].concat();
            assert_eq!(err(&run(&host, &env, &args)), "");
        };
        for _ in 0..2 {
            if has_before {
                hook(&["--before"], line);
            }
            let words = if *line == compound { "a" } else { "a b" };
            run(&host, &env, &["capture", "--", "echo", words]);
            hook(&["--exit", "0"], line);
        }
        hook(&["--exit", "0"], "make");

        let found = lines(&host);
        assert_eq!(found.len(), 3, "{found:?}");
        assert_eq!(found[2], "make");
        assert_eq!(with_output(&host.logs()[0]), found[..2]);
        if has_before {
            assert_eq!(found[0], *line);
        }

        // The hook is not there any more, so its last call does not count.
        run(&host, &env, &["capture", "--", "echo", "alone"]);
        assert_eq!(lines(&host)[3], "trops capture -- echo alone");
    }
}

#[test]
fn claude_code_records_once() {
    let host = Host::new();
    let id = "00000000-0000-0000-0000-000000000001";
    let line = format!("'{TROPS}' capture -- echo a");
    let hook = |event: &str| {
        let call = serde_json::json!({
            "session_id": id,
            "cwd": host.home.path(),
            "hook_event_name": event,
            "tool_name": "Bash",
            "tool_use_id": "call1",
            "tool_input": { "command": line },
            "duration_ms": 1000,
        });
        let mut child = host
            .command(TROPS)
            .args(["hook", "claude-code"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        std::io::Write::write_all(&mut stdin, call.to_string().as_bytes()).unwrap();
        drop(stdin);
        assert!(child.wait().unwrap().success());
    };
    let env = [("CLAUDE_CODE_SESSION_ID", id)];
    hook("SessionStart");
    hook("PreToolUse");
    run(&host, &env, &["capture", "--", "echo", "a"]);
    hook("PostToolUse");
    // In the background, the hook is called before the command has ended.
    hook("PreToolUse");
    hook("PostToolUse");
    run(&host, &env, &["capture", "--", "echo", "a"]);

    assert_eq!(lines(&host), [&*line, &*line]);
    assert_eq!(with_output(&host.logs()[0]), [&*line]);
}
