//! A trops directory of its own, and real shells that use it.

// Each test file uses only a part of this.
#![allow(dead_code)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use tempfile::TempDir;
use trops::config::Config;
use trops::record::{Details, Record};
use trops::session_log::read;

pub const TROPS: &str = env!("CARGO_BIN_EXE_trops");

pub struct Host {
    pub home: TempDir,
}

/// What a shell printed, without the prompts.
pub struct Run {
    pub out: String,
    pub err: String,
}

impl Host {
    pub fn new() -> Self {
        let host = Self {
            home: TempDir::new().unwrap(),
        };
        host.setup(&[]);
        host
    }

    /// One of several hosts. The real name of this computer does not matter. It
    /// only syncs when the test says so.
    pub fn named(name: &str, remote: &Path) -> Self {
        let host = Self {
            home: TempDir::new().unwrap(),
        };
        fs::create_dir(host.dir()).unwrap();
        let config = Config::new_file(&name.parse().unwrap());
        let config = config.replace("automatic = true", "automatic = false");
        fs::write(host.dir().join("config.toml"), config).unwrap();
        host.setup(&["--remote", remote.to_str().unwrap()]);
        host
    }

    pub fn dir(&self) -> PathBuf {
        self.home.path().join("trops")
    }

    pub fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", self.home.path())
            .env("TROPS_DIR", self.dir())
            .current_dir(self.home.path());
        command
    }

    pub fn setup(&self, args: &[&str]) {
        let output = self.command(TROPS).arg("setup").args(args).output();
        assert!(output.unwrap().status.success());
    }

    /// Types `lines` into an interactive shell.
    pub fn shell(&self, shell: &str, lines: &str) -> Run {
        self.shell_with(shell, &[], lines)
    }

    pub fn shell_with(&self, shell: &str, env: &[(&str, &str)], lines: &str) -> Run {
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

    pub fn logs(&self) -> Vec<Vec<Record>> {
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

/// The commands in the only log: line, directory, exit code and duration.
pub fn commands(host: &Host) -> Vec<trops::record::Command> {
    let mut logs = host.logs();
    assert_eq!(logs.len(), 1);
    let records = logs.remove(0).into_iter();
    records
        .filter_map(|record| match record.details {
            Details::Command(command) => Some(command),
            _ => None,
        })
        .collect()
}

pub fn lines(host: &Host) -> Vec<String> {
    commands(host).into_iter().map(|c| c.command).collect()
}

#[track_caller]
pub fn assert_contains(text: &str, part: &str) {
    assert!(text.contains(part), "{part:?} is missing in:\n{text}");
}

pub const SHELLS: [&str; 2] = ["zsh", "bash"];
