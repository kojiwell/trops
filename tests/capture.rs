//! `trops capture`, with and without a terminal.

mod common;

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use common::{Host, SHELLS, TROPS, assert_contains, lines};
use nix::libc;
use nix::pty::{Winsize, openpty};
use trops::record::{Details, Output, RecordId};

fn trops(host: &Host, args: &[&str]) -> String {
    let output = host.command(TROPS).args(args).output().unwrap();
    String::from_utf8(output.stdout).unwrap()
}

/// The outputs, and the commands that they belong to.
fn outputs(host: &Host) -> Vec<(String, RecordId, Output)> {
    let log = host.logs().remove(0);
    let line = |id: &RecordId| {
        let record = log.iter().find(|record| record.id == *id).unwrap();
        match &record.details {
            Details::Command(command) => command.command.clone(),
            other => panic!("not a command: {other:?}"),
        }
    };
    log.iter()
        .filter_map(|record| match &record.details {
            Details::Output(output) => Some((line(&output.of), output.of.clone(), output.clone())),
            _ => None,
        })
        .collect()
}

fn text(host: &Host, id: &RecordId) -> String {
    let shown = trops(host, &["show", "--output", &id.to_string()]);
    shown.split_once("):\n").unwrap().1.to_owned()
}

#[test]
fn the_output_belongs_to_the_command() {
    for shell in SHELLS {
        let host = Host::new();

        let run = host.shell(
            shell,
            "trops on
trops capture -- sh -c 'echo out; echo err >&2; exit 3'
echo \"code=$?\"
trops capture -- echo --password hunter2 | sed s/hunter/visible/
echo in | trops capture cat >f
trops capture -- no-such-program; echo \"code=$?\"
trops capture -- echo a && trops capture -- echo b",
        );

        assert_contains(&run.out, "out\n");
        assert_contains(&run.err, "err\n");
        assert_contains(&run.out, "code=3");
        assert_contains(&run.out, "--password visible2");
        assert_contains(&run.err, "trops: cannot run no-such-program: ");
        assert_contains(&run.out, "code=127");
        // One record for each line, and only those.
        assert_eq!(lines(&host).len(), 6, "{:?}", lines(&host));
        let outputs = outputs(&host);
        let texts: Vec<_> = outputs.iter().map(|(_, id, _)| text(&host, id)).collect();
        assert_eq!(outputs.len(), 5, "{outputs:?}");
        assert_contains(&outputs[0].0, "trops capture -- sh -c");
        assert!(["out\nerr\n", "err\nout\n"].contains(&&*texts[0]));
        assert_eq!(texts[1], "--password [masked]\n");
        assert_eq!(outputs[1].2.masked, 1);
        assert_eq!(texts[2], "in\n");
        // Two outputs of the same line.
        assert_eq!(outputs[3].1, outputs[4].1);
        assert_contains(&texts[3], "a\n\nOutput (2 bytes):\nb\n");

        // The table shows it, although trops itself is small.
        assert_contains(&trops(&host, &["log"]), "trops capture -- echo a &&");
        let id = outputs[1].1.to_string();
        assert_contains(&trops(&host, &["show", &id]), "Add --output to see it");
        let json = trops(&host, &["show", &id, "--output", "--json"]);
        assert_contains(&json, r#""text":"--password [masked]\n""#);
        let found = host
            .command("grep")
            .args(["-r", "hunter2"])
            .arg(host.dir())
            .output();
        assert!(found.unwrap().stdout.is_empty());
    }
}

#[test]
fn files_are_found_behind_capture() {
    let host = Host::new();
    host.shell("zsh", "trops on\ntrops capture -- touch f");
    assert!(host.logs()[0].iter().any(|record| {
        matches!(&record.details, Details::File(file) if file.path.ends_with("/f"))
    }));
}

/// The output of such a line must not go to the next one.
#[test]
fn a_line_that_is_not_recorded() {
    let host = Host::new();
    host.shell(
        "zsh",
        "setopt hist_ignore_space\ntrops on\n trops capture -- echo hidden\nsleep 0.5\npwd\necho b\ntrops capture -- echo c",
    );
    let outputs = outputs(&host);
    assert_eq!(outputs.len(), 1);
    assert_eq!(outputs[0].0, "trops capture -- echo c");
}

#[test]
fn a_long_output_is_cut() {
    let host = Host::new();
    let config = host.dir().join("config.toml");
    let settings = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, settings.replace("= 1000000", "= 100")).unwrap();
    let run = host.shell("zsh", "trops on\ntrops capture -- seq 100000 | tail -n 1");
    assert_contains(&run.out, "100000\n");
    let (_, id, output) = outputs(&host).remove(0);
    assert_eq!(output.bytes, 588_895);
    assert_eq!(output.omitted, 588_795);
    let text = text(&host, &id);
    assert!(text.starts_with("1\n2\n") && text.ends_with("\n100000\n"));
    assert_contains(&text, "[trops left out 588795 bytes here]");
}

#[test]
fn without_a_session_nothing_is_run() {
    let host = Host::new();
    let output = host
        .command(TROPS)
        .args(["capture", "--", "touch", "f"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert_contains(
        &String::from_utf8_lossy(&output.stderr),
        "Run trops on first",
    );
    assert!(!host.home.path().join("f").exists());
}

/// A terminal of 100 columns with a program in it.
struct Screen {
    keyboard: File,
    output: mpsc::Receiver<Vec<u8>>,
    seen: String,
    child: std::process::Child,
}

impl Screen {
    fn new(mut command: Command) -> Self {
        let size = Winsize {
            ws_row: 30,
            ws_col: 100,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let pair = openpty(&size, None).unwrap();
        let inner = || Stdio::from(pair.slave.try_clone().unwrap());
        command.stdin(inner()).stdout(inner()).stderr(inner());
        // SAFETY: both calls are allowed between fork and exec.
        unsafe {
            command.pre_exec(|| {
                nix::unistd::setsid()?;
                libc::ioctl(0, libc::TIOCSCTTY as _, 0);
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
        // Kept open, because the last output can get lost otherwise.
        std::mem::forget(pair.slave);
        Self {
            keyboard: File::from(master),
            output,
            seen: String::new(),
            child,
        }
    }

    fn type_keys(&mut self, keys: &str) {
        self.keyboard.write_all(keys.as_bytes()).unwrap();
    }

    /// Waits until the text appears after what was waited for before.
    #[track_caller]
    fn wait_for(&mut self, text: &str) {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(place) = self.seen.find(text) {
                self.seen.drain(..place + text.len());
                return;
            }
            let left = end.saturating_duration_since(Instant::now());
            match self.output.recv_timeout(left) {
                Ok(part) => self.seen += &String::from_utf8_lossy(&part),
                Err(_) => panic!("{text:?} did not appear in {:?}", self.seen),
            }
        }
    }
}

/// A recording shell in a terminal.
fn terminal(host: &Host) -> Screen {
    let mut command = host.command("zsh");
    command.args(["-f", "-i"]).env("TERM", "xterm");
    command.env("PS1", "ready> ");
    let mut screen = Screen::new(command);
    screen.wait_for("ready> ");
    // One line, because the editor of the shell shows what is typed.
    screen.type_keys(&format!("eval \"$('{TROPS}' shell-init zsh)\"; trops on\n"));
    screen.wait_for("trops is on.");
    screen.wait_for("ready> ");
    screen
}

#[test]
fn in_a_terminal_everything_works_as_usual() {
    let host = Host::new();
    let mut screen = terminal(&host);
    let script = host.home.path().join("ask");
    std::fs::write(
        &script,
        r#"test -t 0 && test -t 1 && test -t 2 && printf '\033[31mcolour\033[0m\n'
stty size
stty -echo; printf 'secret? '; read -r secret </dev/tty; stty echo; echo
printf 'name? '; read -r name; echo "hello $name, ${#secret}"
trap 'echo stopped; exit 7' INT
echo waiting; while :; do sleep 0.1; done
"#,
    )
    .unwrap();

    screen.type_keys("trops capture -- sh ask; echo code=$?\n");
    screen.wait_for("\x1b[31mcolour\x1b[0m\r\n30 100\r\nsecret? ");
    screen.type_keys("hunter2\n");
    screen.wait_for("name? ");
    screen.type_keys("user1\n");
    screen.wait_for("user1\r\nhello user1, 7\r\nwaiting\r\n");
    screen.type_keys("\x03");
    screen.wait_for("stopped\r\n");
    screen.wait_for("code=7");
    screen.wait_for("ready> ");
    // The terminal is as it was: Enter and Ctrl-C work in the shell.
    screen.type_keys("stty -a | grep -c ' icanon'\n");
    screen.wait_for("1\r\n");
    screen.type_keys("exit\n");
    screen.child.wait().unwrap();

    let (_, id, _) = outputs(&host).remove(0);
    let text = text(&host, &id);
    assert_eq!(
        text,
        "colour\n30 100\nsecret? \nname? user1\nhello user1, 7\nwaiting\n^Cstopped\n"
    );
}

/// A program in the background keeps the terminal open.
#[test]
fn it_does_not_wait_for_the_background() {
    let host = Host::new();
    let mut screen = terminal(&host);
    let start = Instant::now();
    screen.type_keys("trops capture -- sh -c 'sleep 30 & echo done'\n");
    screen.wait_for("done\r\n");
    screen.wait_for("ready> ");
    assert!(start.elapsed() < Duration::from_secs(15));
    screen.type_keys("exit\n");
}

#[test]
fn colours_stay_when_only_the_screen_is_a_terminal() {
    let host = Host::new();
    let mut screen = terminal(&host);
    screen.type_keys(
        "echo in | trops capture -- sh -c 'test -t 0 || test -t 1 && cat && echo yes'\n",
    );
    screen.wait_for("in\r\nyes\r\n");
    screen.wait_for("ready> ");
    screen.type_keys("exit\n");
}

#[test]
fn no_record_points_to_output_that_is_missing() {
    let host = Host::new();
    let run = host.shell(
        "zsh",
        "trops on\nmv trops/repo/.git away\ntrops capture -- echo a\nmv away trops/repo/.git\ntrops capture -- echo b",
    );
    assert_contains(&run.err, "this command was not fully recorded");
    let outputs = outputs(&host);
    assert_eq!(outputs.len(), 1, "{outputs:?}");
    assert_contains(&text(&host, &outputs[0].1), "b\n");
}
