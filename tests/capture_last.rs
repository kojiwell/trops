//! `trops capture --last` in a real tmux.

mod common;

use std::process::Command;
use std::time::{Duration, Instant};

use common::{Host, SHELLS, TROPS, assert_contains};
use trops::record::{Details, RecordId};

/// A tmux of its own, which is stopped at the end.
struct Tmux<'a> {
    host: &'a Host,
    socket: String,
}

impl<'a> Tmux<'a> {
    fn new(host: &'a Host, shell: &str, prompt: &str) -> Self {
        let tmux = Self {
            host,
            // Not in the home directory, whose path can be too long.
            socket: format!("trops-test-{}-{shell}", std::process::id()),
        };
        let start = match shell {
            "zsh" => "zsh -f -i",
            _ => "bash --norc --noprofile -i",
        };
        let status = tmux
            .command()
            .args([
                "-f",
                "/dev/null",
                "new-session",
                "-d",
                "-x",
                "60",
                "-y",
                "50",
            ])
            .arg(format!("PS1='{prompt}' {start}"))
            .env("TERM", "xterm")
            .env("LC_ALL", "en_US.UTF-8")
            .status();
        assert!(status.unwrap().success());
        tmux.wait_for("ready>");
        tmux.type_line(&format!(
            "eval \"$('{TROPS}' shell-init {shell})\"; trops on"
        ));
        tmux.wait_for("trops is on.");
        tmux
    }

    fn command(&self) -> Command {
        let mut command = self.host.command("tmux");
        command.args(["-L", &self.socket]);
        command
    }

    /// What is typed before the prompt appears would look like output.
    #[track_caller]
    fn type_line(&self, line: &str) {
        let start = Instant::now();
        loop {
            let screen = self.screen();
            if screen.trim_end().ends_with(['>', ']']) {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "no prompt in:\n{screen}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        for keys in [&["-l", line] as &[&str], &["Enter"]] {
            let status = self.command().arg("send-keys").args(keys).status();
            assert!(status.unwrap().success());
        }
    }

    fn screen(&self) -> String {
        let output = self
            .command()
            .args(["capture-pane", "-p", "-S", "-"])
            .output();
        String::from_utf8(output.unwrap().stdout).unwrap()
    }

    #[track_caller]
    fn wait_for(&self, text: &str) {
        let start = Instant::now();
        while !self.screen().contains(text) {
            let screen = self.screen();
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "{text:?} is missing in:\n{screen}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Tmux<'_> {
    fn drop(&mut self) {
        let _ = self.command().arg("kill-server").status();
    }
}

fn outputs(host: &Host) -> Vec<RecordId> {
    let log = host.logs().remove(0);
    log.into_iter()
        .filter_map(|record| match record.details {
            Details::Output(output) => Some(output.of),
            _ => None,
        })
        .collect()
}

#[test]
fn the_last_output_is_kept_after_a_question() {
    for shell in SHELLS {
        let host = Host::new();
        let tmux = Tmux::new(&host, shell, "\nplace\nready> ");
        tmux.type_line("echo first; echo end1");
        tmux.wait_for("\nend1\n");
        // Longer than a line of the window.
        let long = "x".repeat(70);
        tmux.type_line(&format!(
            "seq 30; echo password=hunter2; echo {long}; echo; echo end2"
        ));
        tmux.wait_for("\nend2\n");
        tmux.type_line("trops status");
        tmux.wait_for("Directory:");

        tmux.type_line("trops capture --last");
        tmux.wait_for("more lines ...");
        tmux.wait_for("Keep this output? [y/N]");
        tmux.type_line("n");
        tmux.wait_for("Not kept.");
        assert_eq!(outputs(&host), []);

        tmux.type_line("clear");
        tmux.type_line("echo cleared; echo end3");
        tmux.wait_for("\nend3\n");
        tmux.type_line("trops capture --last");
        tmux.wait_for("Keep this output? [y/N]");
        tmux.type_line("y");
        tmux.wait_for("Kept. To see it");
        let of = outputs(&host);
        assert_eq!(of.len(), 1);
        let show = |id: &RecordId| {
            let args = ["show", "--output", &id.to_string()];
            let output = host.command(TROPS).args(args).output().unwrap();
            String::from_utf8(output.stdout).unwrap()
        };
        assert!(
            show(&of[0]).ends_with("):\ncleared\nend3\n"),
            "{}",
            show(&of[0])
        );

        tmux.type_line(&format!(
            "seq 30; echo password=hunter2; echo {long}; echo; echo end4"
        ));
        tmux.wait_for("\nend4\n");
        tmux.type_line("trops capture --last");
        tmux.wait_for("more lines ...");
        tmux.type_line("yes");
        let start = Instant::now();
        while outputs(&host).len() < 2 && start.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(50));
        }
        let text = show(&outputs(&host)[1]);
        assert_contains(&text, "):\n1\n2\n");
        assert!(
            text.ends_with(&format!("30\npassword=[masked]\n{long}\n\nend4\n")),
            "{shell}: {text}"
        );
    }
}

#[test]
fn outside_tmux_it_says_what_to_do() {
    let host = Host::new();
    let run = host.shell(
        "zsh",
        "trops on\ntrops capture --last\necho a\ntrops capture --last",
    );
    assert_contains(&run.err, "no command was recorded in this session yet");
    assert_contains(
        &run.err,
        "--last works only inside tmux. Run it again with: trops capture -- echo a",
    );
    assert_eq!(outputs(&host), []);
}
