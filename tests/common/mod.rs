//! A trops directory of its own, and real shells that use it.

// Each test file uses only a part of this.
#![allow(dead_code)]

pub mod repo;

use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use nix::fcntl::{FcntlArg, FdFlag, fcntl};
use nix::libc;
use nix::pty::{Winsize, openpty};
use nix::sys::termios::{Termios, tcgetattr};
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
    /// only syncs when the test says so, and may send its records.
    pub fn named(name: &str, remote: &Path) -> Self {
        let host = Self {
            home: TempDir::new().unwrap(),
        };
        fs::create_dir(host.dir()).unwrap();
        let config = Config::new_file(&name.parse().unwrap());
        let config = config.replace("automatic = true", "automatic = false");
        fs::write(host.dir().join("config.toml"), config).unwrap();
        host.setup(&["--remote", remote.to_str().unwrap(), "--yes"]);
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
        self.keep_temporary_content();
    }

    /// The tests work in a place for temporary files. This is what `trops
    /// no-content remove` does with all of these places.
    pub fn keep_temporary_content(&self) {
        fs::create_dir_all(self.dir().join("state")).unwrap();
        let list = serde_json::to_vec(&trops::no_content::DEFAULTS).unwrap();
        fs::write(self.dir().join("state/content-kept.json"), list).unwrap();
    }

    /// Types `lines` into an interactive shell.
    pub fn shell(&self, shell: &str, lines: &str) -> Run {
        self.shell_with(shell, &[], lines)
    }

    pub fn shell_with(&self, shell: &str, env: &[(&str, &str)], lines: &str) -> Run {
        let mut child = self
            .command(shell)
            .args(shell_args(shell))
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

fn shell_args(shell: &str) -> &'static [&'static str] {
    match shell {
        "zsh" => &["-f", "-i"],
        _ => &["--norc", "--noprofile", "-i"],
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

/// A row of a table without its time. The day comes before it if a row of the
/// table is from another day, also if a test runs past midnight.
pub fn without_time(line: &str) -> &str {
    let split = |line: &'_ str| -> (usize, bool, bool) {
        let end = line.find(' ').unwrap_or(line.len());
        let word = &line[..end];
        let is_number = |c: char| c.is_ascii_digit() || c == ':' || c == '-';
        let is_number = word.chars().all(is_number);
        (
            end,
            is_number && word.contains(':'),
            is_number && word.contains('-'),
        )
    };
    let line = line.trim_start();
    let (end, is_time, is_day) = split(line);
    let rest = line[end..].trim_start();
    if is_time {
        return rest;
    }
    let (end, is_time, _) = split(rest);
    if is_day && is_time {
        return rest[end..].trim_start();
    }
    line
}

pub const SHELLS: [&str; 2] = ["zsh", "bash"];

/// A terminal of 100 columns with a program in it. The program ends with it.
pub struct Screen {
    keyboard: File,
    /// Kept open, because the last output can get lost otherwise.
    inside: OwnedFd,
    output: mpsc::Receiver<Vec<u8>>,
    seen: String,
    pub child: std::process::Child,
}

impl Screen {
    pub fn new(mut command: Command) -> Self {
        let size = Winsize {
            ws_row: 30,
            ws_col: 100,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let pair = openpty(&size, None).unwrap();
        // The programs of other tests must not keep this terminal open.
        for end in [&pair.master, &pair.slave] {
            fcntl(end, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC)).unwrap();
        }
        let inner = || Stdio::from(pair.slave.try_clone().unwrap());
        command.stdin(inner()).stdout(inner()).stderr(inner());
        // SAFETY: these calls are allowed between fork and exec.
        unsafe {
            command.pre_exec(|| {
                nix::unistd::setsid()?;
                libc::ioctl(0, libc::TIOCSCTTY as _, 0);
                // A script that starts the tests with `&` turns Ctrl-C off.
                libc::signal(libc::SIGINT, libc::SIG_DFL);
                Ok(())
            });
        }
        let child = command.spawn().unwrap();
        drop(command);
        let master: OwnedFd = pair.master;
        let mut reader = File::from(master.try_clone().unwrap());
        let (sender, output) = mpsc::channel();
        std::thread::spawn(move || {
            let mut buffer = [0; 4096];
            while let Ok(length @ 1..) = reader.read(&mut buffer) {
                if sender.send(buffer[..length].to_vec()).is_err() {
                    break;
                }
            }
        });
        Self {
            keyboard: File::from(master),
            inside: pair.slave,
            output,
            seen: String::new(),
            child,
        }
    }

    pub fn type_keys(&mut self, keys: &str) {
        self.keyboard.write_all(keys.as_bytes()).unwrap();
    }

    /// Pastes several lines at once and presses Enter. Waits for the next prompt,
    /// and returns what appeared before it.
    #[track_caller]
    pub fn paste(&mut self, lines: &str) -> String {
        self.type_keys(&format!("\x1b[200~{lines}\x1b[201~\r"));
        // The shell can draw the prompt again while it shows the lines. It
        // prints this when it stops reading keys.
        self.wait_for("\x1b[?2004l");
        self.wait_for("ready> ")
    }

    pub fn settings(&self) -> Termios {
        tcgetattr(&self.inside).unwrap()
    }

    pub fn resize(&self, columns: u16, lines: u16) {
        let size = Winsize {
            ws_row: lines,
            ws_col: columns,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let terminal = std::os::fd::AsRawFd::as_raw_fd(&self.inside);
        // SAFETY: `size` is what this request reads.
        let result = unsafe { libc::ioctl(terminal, libc::TIOCSWINSZ as _, &size) };
        assert_eq!(result, 0);
    }

    /// Waits until everything that appeared after what was waited for before is
    /// as wanted. Later waits start with the same text.
    #[track_caller]
    pub fn wait_until(&mut self, is_wanted: impl Fn(&str) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !is_wanted(&self.seen) {
            let left = end.saturating_duration_since(Instant::now());
            match self.output.recv_timeout(left) {
                Ok(part) => self.seen += &String::from_utf8_lossy(&part),
                Err(_) => panic!("this is not as wanted: {:?}", self.seen),
            }
        }
    }

    pub fn seen(&self) -> &str {
        &self.seen
    }

    /// Waits until the text appears after what was waited for before.
    #[track_caller]
    pub fn wait_for(&mut self, text: &str) -> String {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(place) = self.seen.find(text) {
                let rest = self.seen.split_off(place + text.len());
                return std::mem::replace(&mut self.seen, rest);
            }
            let left = end.saturating_duration_since(Instant::now());
            match self.output.recv_timeout(left) {
                Ok(part) => self.seen += &String::from_utf8_lossy(&part),
                Err(_) => panic!("{text:?} did not appear in {:?}", self.seen),
            }
        }
    }
}

/// A shell that is left behind keeps its terminal, and a computer has only a few
/// hundred of them.
impl Drop for Screen {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A recording shell in a terminal.
pub fn terminal(host: &Host, shell: &str) -> Screen {
    let mut command = host.command(shell);
    command.args(shell_args(shell)).env("TERM", "xterm");
    command.env("PS1", "ready> ");
    let mut screen = Screen::new(command);
    screen.wait_for("ready> ");
    // One line, because the editor of the shell shows what is typed.
    screen.type_keys(&format!(
        "eval \"$('{TROPS}' shell-init {shell})\"; trops on\n"
    ));
    screen.wait_for("trops is on.");
    screen.wait_for("ready> ");
    screen
}
