//! Runs real shells with the setup from `trops shell-init`.

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use tempfile::TempDir;
use trops::record::{Details, Record};
use trops::session_log::read;

const TROPS: &str = env!("CARGO_BIN_EXE_trops");

struct Host {
    home: TempDir,
}

/// What a shell printed, without the prompts.
struct Run {
    out: String,
    err: String,
}

impl Host {
    fn new() -> Self {
        let host = Self {
            home: TempDir::new().unwrap(),
        };
        host.setup(&[]);
        host
    }

    fn dir(&self) -> PathBuf {
        self.home.path().join("trops")
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", self.home.path())
            .env("TROPS_DIR", self.dir())
            .current_dir(self.home.path());
        command
    }

    fn setup(&self, args: &[&str]) {
        let output = self.command(TROPS).arg("setup").args(args).output();
        assert!(output.unwrap().status.success());
    }

    /// Types `lines` into an interactive shell.
    fn shell(&self, shell: &str, lines: &str) -> Run {
        self.shell_with(shell, &[], lines)
    }

    fn shell_with(&self, shell: &str, env: &[(&str, &str)], lines: &str) -> Run {
        let args: &[&str] = match shell {
            "zsh" => &["-f", "-i"],
            _ => &["--norc", "--noprofile", "-i"],
        };
        let mut child = self
            .command(shell)
            .args(args)
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|error| panic!("{shell} is needed for this test: {error}"));
        let init = format!("eval \"$('{TROPS}' shell-init {shell})\"\n");
        let mut stdin = child.stdin.take().unwrap();
        stdin
            .write_all((init + lines + "\nexit\n").as_bytes())
            .unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        Run {
            out: String::from_utf8(output.stdout).unwrap(),
            err: String::from_utf8(output.stderr).unwrap(),
        }
    }

    fn logs(&self) -> Vec<Vec<Record>> {
        fs::read_dir(self.dir().join("live"))
            .unwrap()
            .map(|entry| {
                let contents = read(&entry.unwrap().path()).unwrap();
                assert_eq!(contents.unreadable, []);
                contents.records
            })
            .collect()
    }
}

#[track_caller]
fn assert_contains(text: &str, part: &str) {
    assert!(text.contains(part), "{part:?} is missing in:\n{text}");
}

const SHELLS: [&str; 2] = ["zsh", "bash"];

#[test]
fn on_starts_a_session_and_off_ends_it() {
    for shell in SHELLS {
        let host = Host::new();

        let run = host.shell(
            shell,
            "trops on\necho \"during=$TROPS_SESSION\"\ntrops off\necho \"after=${TROPS_SESSION-none}\"",
        );

        let logs = host.logs();
        assert_eq!(logs.len(), 1, "{shell}: {}", run.err);
        let first = &logs[0][0];
        let id = first.id.session.to_string();
        assert_contains(&run.out, &format!("trops is on. Session: {id}"));
        assert_contains(&run.out, &format!("during={id}"));
        assert_contains(&run.out, "after=none");
        let Details::Session(session) = &first.details else {
            panic!("the first record is not a session");
        };
        assert_eq!(session.workspace, None);
        assert_eq!(session.parent, None);
    }
}

#[test]
fn the_short_names_and_a_workspace() {
    for shell in SHELLS {
        let host = Host::new();
        host.setup(&["--workspace", "work"]);

        let run = host.shell(shell, "ontrops work\nofftrops");

        assert_contains(&run.out, "trops is on");
        assert_contains(&run.out, "trops is off");
        let Details::Session(session) = &host.logs()[0][0].details else {
            panic!("the first record is not a session");
        };
        assert_eq!(session.workspace.as_deref(), Some("work"));
    }
}

#[test]
fn each_shell_gets_its_own_session() {
    for shell in SHELLS {
        let host = Host::new();
        // The second shell inherits the environment of the first one.
        host.shell(shell, "trops on");
        host.shell_with(shell, &[("TROPS_SESSION", "k7m2q9x4")], "trops on");

        let logs = host.logs();
        assert_eq!(logs.len(), 2);
        assert_ne!(logs[0][0].id, logs[1][0].id);
    }
}

#[test]
fn wrong_use_gives_a_clear_message() {
    for shell in SHELLS {
        let host = Host::new();

        let run = host.shell(shell, "trops off\ntrops on\ntrops on\necho \"code=$?\"");
        assert_contains(&run.err, "not on in this shell");
        assert_contains(&run.err, "already on");
        assert_contains(&run.out, "code=1");
        assert_eq!(host.logs().len(), 1);

        let run = host.shell(
            shell,
            "trops on other\necho \"code=$? ${TROPS_SESSION-none}\"",
        );
        assert_contains(&run.err, "Run: trops setup --workspace other");
        assert_contains(&run.out, "code=1 none");
        assert_eq!(host.logs().len(), 1);
    }
}

#[test]
fn the_older_trops_is_noticed() {
    for shell in SHELLS {
        let host = Host::new();

        let run = host.shell(shell, "export TROPS_SID=abc\ntrops on");
        assert_contains(&run.err, "Stop it first with offtrops");

        // `offtrops` must still be the one of the older trops.
        let run = host.shell_with(
            shell,
            &[("TROPS_SID", "abc")],
            "type offtrops || echo untouched",
        );
        assert_contains(&run.err, "the new one was not loaded");
        assert_contains(&run.out, "untouched");
        assert_eq!(host.logs().len(), 0);
    }
}

#[test]
fn other_commands_and_help_still_work() {
    for shell in SHELLS {
        let host = Host::new();
        let run = host.shell(shell, "trops --version\ntrops on --help\ntrops setup");
        assert_contains(&run.out, concat!("trops ", env!("CARGO_PKG_VERSION")));
        assert_contains(&run.out, "Usage: trops on [WORKSPACE]");
        assert_contains(&run.out, "already set up");
        assert_eq!(host.logs().len(), 0);
    }
}

#[test]
fn without_the_shell_setup_the_program_explains_it() {
    let host = Host::new();
    for command in ["on", "off"] {
        let output = host.command(TROPS).arg(command).output().unwrap();
        assert!(!output.status.success());
        let message = String::from_utf8(output.stderr).unwrap();
        assert_contains(&message, "trops shell-init zsh");
    }
}
