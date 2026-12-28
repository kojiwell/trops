//! `trops log -i` in real terminals.

mod common;

use std::os::unix::process::ExitStatusExt;
use std::process::Command;

use common::{Host, SHELLS, Screen, TROPS, assert_contains, lines, terminal};
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;

/// What is on the screen, from the instructions that `src/terminal.rs` uses.
fn rows(seen: &str) -> Vec<String> {
    let Some((_, seen)) = seen.rsplit_once("\x1b[?1049h") else {
        return Vec::new();
    };
    let mut rows: Vec<String> = Vec::new();
    let mut row = 0;
    for part in seen.split('\x1b').skip(1) {
        let Some(end) = part.find(|c: char| c.is_ascii_alphabetic()) else {
            continue;
        };
        let (code, text) = part.split_at(end + 1);
        match code.as_bytes()[end] {
            b'H' => {
                row = code[1..].split(';').next().unwrap().parse().unwrap();
                // Each picture is drawn from the top.
                rows.resize(row, String::new());
                rows[row - 1].clear();
            }
            // At the end of a full line, it takes the last character away.
            b'K' if row > 0 => assert_eq!(rows[row - 1], ""),
            _ => {}
        }
        if row > 0 {
            rows[row - 1].push_str(text);
        }
    }
    rows
}

/// Waits until the marked row ends like this.
#[track_caller]
fn wait_for_mark(screen: &mut Screen, end: &str) {
    screen.wait_until(|seen| {
        let rows = rows(seen);
        let marked = rows.iter().find(|row| row.starts_with("> "));
        // The foot is drawn last.
        rows.last().is_some_and(|foot| foot.contains(" of "))
            && marked.is_some_and(|row| row.ends_with(end))
    });
}

#[track_caller]
fn wait_for_row(screen: &mut Screen, part: &str) {
    screen.wait_until(|seen| rows(seen).iter().any(|row| row.contains(part)));
}

/// `trops log -i` without a shell.
fn log(host: &Host, args: &[&str], env: &[(&str, &str)]) -> Screen {
    let mut command = host.command(TROPS);
    command.args(["log", "-i"]).args(args).env("TERM", "xterm");
    command.envs(env.iter().copied());
    Screen::new(command)
}

fn trops(host: &Host, args: &[&str]) -> std::process::Output {
    host.command(TROPS).args(args).output().unwrap()
}

fn host_with(lines: &str) -> Host {
    let host = Host::new();
    host.shell("zsh", &format!("trops on\n{lines}"));
    host
}

#[test]
fn choose_a_row_and_open_it() {
    for shell in SHELLS {
        let host = Host::new();
        let mut screen = terminal(&host, shell);
        screen.type_keys("echo one > f\n");
        screen.wait_for("ready> ");
        screen.type_keys("trops capture -- echo two\n");
        screen.wait_for("ready> ");
        let before = lines(&host).len();

        screen.type_keys("trops log -i\n");
        wait_for_mark(&mut screen, "trops capture -- echo two");
        screen.type_keys("\x1b[A");
        wait_for_mark(&mut screen, "/f");
        screen.type_keys("\r");
        wait_for_row(&mut screen, "Command:   echo one > f");
        wait_for_row(&mut screen, "+one");
        screen.type_keys("\x1b");
        wait_for_mark(&mut screen, "/f");
        // The output that was kept is there without a question.
        screen.type_keys("j\r");
        wait_for_row(&mut screen, "Output (5 bytes):");
        screen.type_keys("q");
        wait_for_mark(&mut screen, "trops capture -- echo two");
        screen.type_keys("q");
        screen.wait_for("\x1b[?1049l");
        screen.wait_for("ready> ");

        // It is a command like the others.
        let lines = lines(&host);
        assert_eq!(lines.len(), before + 1, "{shell}");
        assert_eq!(lines.last().unwrap(), "trops log -i");
    }
}

#[test]
fn search() {
    let host = host_with("echo Apple\necho banana\necho apple pie\necho cherry");
    let mut screen = log(&host, &[], &[]);
    wait_for_mark(&mut screen, "echo cherry");
    screen.type_keys("/apple");
    wait_for_row(&mut screen, "/apple_");
    wait_for_mark(&mut screen, "echo apple pie");
    screen.type_keys("\r\x1b[H");
    wait_for_mark(&mut screen, "echo Apple");
    let shown = rows(screen.seen());
    assert!(!shown.iter().any(|row| row.contains("banana")), "{shown:?}");
    // The same row is marked when all are back.
    screen.type_keys("\x1b");
    wait_for_row(&mut screen, "echo banana");
    wait_for_mark(&mut screen, "echo Apple");
    screen.type_keys("/xyz");
    wait_for_row(&mut screen, "Nothing has this text");
}

/// Both show the same, and the options choose the same rows.
#[test]
fn the_same_as_log_and_show() {
    let host = host_with(
        "printf 'a\\tb\\n' > f\ntrops tag 'app#12'\nprintf 'c\\n' > f\ntrops note 'a note'\necho d",
    );
    let text = |output: std::process::Output| String::from_utf8(output.stdout).unwrap();
    for options in [
        &["--all"] as &[&str],
        &["--tag", "app#12"],
        &["--limit", "2"],
    ] {
        let table = text(trops(&host, &[&["log"], options].concat()));
        let commands = table.lines().skip(1);
        let mut screen = log(&host, options, &[]);
        wait_for_row(&mut screen, "q quit");
        let shown = rows(screen.seen());
        let shown = &shown[1..shown.len() - 1];
        let shown: Vec<&String> = shown.iter().filter(|row| !row.is_empty()).collect();
        assert_eq!(
            shown.len(),
            commands.clone().count(),
            "{options:?} {shown:#?}"
        );
        for (row, line) in shown.iter().zip(commands) {
            // The same time, number, tags and command.
            let start = |text: &str| {
                let words = text.trim_start_matches("> ").split_whitespace();
                words.take(4).collect::<Vec<_>>().join(" ")
            };
            assert_eq!(start(row), start(line));
        }
    }

    let mut screen = log(&host, &["--tag", "app#12", "--by", "human"], &[]);
    wait_for_mark(&mut screen, "echo d");
    screen.type_keys("g\r");
    wait_for_row(&mut screen, "q back");
    let shown = rows(screen.seen());
    let id = shown[0].strip_prefix("Record:    ").unwrap().to_owned();
    let details = text(trops(&host, &["show", &id, "--output"])).replace('\t', "      ");
    let shown = shown[..shown.len() - 1].join("\n");
    assert_eq!(shown.trim_end(), details.trim_end());
}

#[test]
fn unread_counts_as_read_when_it_was_closed() {
    let host = host_with("trops tag b\necho one\necho two");
    let id = String::from_utf8(trops(&host, &["on", "--print-session"]).stdout).unwrap();
    let env = [("TROPS_SESSION", id.trim())];
    let options = ["--unread", "--tag", "b"];

    let mut screen = log(&host, &options, &env);
    // From the oldest one on.
    wait_for_mark(&mut screen, "echo one");
    screen.type_keys("\x03");
    assert_eq!(screen.child.wait().unwrap().signal(), Some(2));
    let mut screen = log(&host, &options, &env);
    wait_for_mark(&mut screen, "echo one");
    screen.type_keys("q");
    assert!(screen.child.wait().unwrap().success());

    let mut screen = log(&host, &options, &env);
    screen.wait_for("Nothing to show.");
    assert!(screen.child.wait().unwrap().success());
}

/// A terminal is gone when its first program ends, so this is a shell. It says
/// which process trops is, and how it ended.
const BELOW_A_SHELL: &str =
    r#"sh -c 'echo "pid $$."; exec "$@"' sh "$@"; echo "exit $?."; read -r line"#;

#[test]
fn the_terminal_is_as_before() {
    let host = host_with("echo a");
    let ends: [(Result<&str, Signal>, i32); 6] = [
        (Ok("q"), 0),
        (Ok("\x03"), 130),
        (Ok("\r\x03"), 130),
        (Err(Signal::SIGTERM), 143),
        (Err(Signal::SIGHUP), 129),
        (Err(Signal::SIGINT), 130),
    ];
    for (end, code) in ends {
        let mut command = host.command("sh");
        command.args(["-c", BELOW_A_SHELL, "sh", TROPS, "log", "-i"]);
        let mut screen = Screen::new(command_with_term(command));
        screen.wait_for("pid ");
        let pid = screen.wait_for(".").trim_end_matches('.').parse().unwrap();
        wait_for_mark(&mut screen, "echo a");
        let during = screen.settings();
        match end {
            Ok(keys) => screen.type_keys(keys),
            Err(signal) => kill(Pid::from_raw(pid), signal).unwrap(),
        }
        screen.wait_for("\x1b[?7h\x1b[?25h\x1b[?1049l");
        screen.wait_for(&format!("exit {code}."));
        let usual = Screen::new(host.command("cat")).settings();
        assert_eq!(screen.settings(), usual, "{end:?}");
        assert_ne!(during, usual);
    }
}

fn command_with_term(mut command: Command) -> Command {
    command.env("TERM", "xterm");
    command
}

#[test]
fn ctrl_z_and_back() {
    for shell in SHELLS {
        let host = Host::new();
        let mut screen = terminal(&host, shell);
        screen.type_keys("echo a\n");
        screen.wait_for("ready> ");
        screen.type_keys("trops log -i\n");
        wait_for_mark(&mut screen, "echo a");
        screen.type_keys("\x1a");
        screen.wait_for("\x1b[?1049l");
        screen.wait_for("ready> ");
        screen.type_keys("fg\n");
        wait_for_mark(&mut screen, "echo a");
        screen.type_keys("q");
        screen.wait_for("\x1b[?1049l");
        screen.wait_for("ready> ");
        screen.type_keys("echo still $((40 + 2))\n");
        screen.wait_for("still 42");
    }
}

#[test]
fn another_size() {
    let host = host_with("echo 1234567890123456789012345678901234567890\necho b");
    let mut screen = log(&host, &[], &[]);
    wait_for_row(&mut screen, "1234567890");
    screen.resize(30, 4);
    screen.wait_until(|seen| {
        let rows = rows(seen);
        rows.len() == 4 && rows[1].ends_with('…') && rows[2].ends_with("echo b")
    });
    screen.resize(20, 1);
    screen.wait_until(|seen| {
        let rows = rows(seen);
        rows.len() == 1 && rows[0].starts_with("> ")
    });
}

#[test]
fn nothing_of_a_record_controls_the_terminal() {
    let host =
        host_with("printf 'x\\033[2Jy\\n' > f\ntrops capture -- printf 'x\\033]0;t\\007y\\n'");
    let id = host.logs()[0][0].id.session.to_string();
    // As from another host, whose log can have anything in it.
    let log_file = host.dir().join(format!("live/{id}.jsonl"));
    let text = std::fs::read_to_string(&log_file).unwrap();
    let owner = text.split("\"owner\":\"").nth(1).unwrap();
    let owner = &owner[..owner.find('"').unwrap()];
    let bad = r"\u001b[2J\u202e\u009b2J";
    let text = text.replace(
        &format!("\"owner\":\"{owner}\""),
        &format!("\"owner\":\"{bad}\""),
    );
    let text = text.replace("\"command\":\"", &format!("\"command\":\"{bad}"));
    std::fs::write(&log_file, text).unwrap();

    for env in [&[("NO_COLOR", "1")] as &[_], &[]] {
        let mut screen = log(&host, &["--session", &id], env);
        wait_for_row(&mut screen, "printf");
        screen.type_keys("g\r");
        wait_for_row(&mut screen, "+x^[[2Jy");
        screen.type_keys("qG\r");
        wait_for_row(&mut screen, "Command:");
        screen.type_keys("q");
        wait_for_row(&mut screen, "q quit");
        let seen = screen.seen().to_owned();
        for part in ["\x1b[2J", "\x1b]", "\u{202e}", "\u{9b}", "\x07"] {
            assert!(!seen.contains(part), "{part:?} in {seen:?}");
        }
        let has_colours = seen.contains("\x1b[7m") || seen.contains("\x1b[32m");
        assert_eq!(has_colours, env.is_empty());
    }
}

#[test]
fn without_a_terminal_nothing_is_opened() {
    let host = host_with("echo a");
    let output = trops(&host, &["log", "-i"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let error = String::from_utf8(output.stderr).unwrap();
    assert_contains(&error, "needs a terminal for the keyboard and the screen");
    for option in ["--json", "--markdown", "f"] {
        let output = trops(&host, &["log", "-i", option]);
        assert_eq!(output.status.code(), Some(2), "{option}");
        let error = String::from_utf8(output.stderr).unwrap();
        assert_contains(&error, "cannot be used with");
    }

    let mut command: Command = host.command(TROPS);
    command.args(["log", "-i"]).env("TERM", "dumb");
    let mut screen = Screen::new(command);
    screen.wait_for("this terminal cannot do it");
    assert_eq!(screen.child.wait().unwrap().code(), Some(1));
    assert!(!screen.seen().contains("\x1b["));
}
