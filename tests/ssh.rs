//! What a login with SSH passes on, in `LC_TROPS`. There is no SSH here: a shell
//! gets the variables that the SSH server would set.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use common::{Host, SHELLS, Screen, TROPS, assert_contains, terminal};
use trops::record::{Details, Record, Session};

const PASSED_ON: &str = r#"k7m2q9x4:["app#12","b"]"#;

/// Adds a program that prints what `ssh` would pass on from this shell.
fn add_show(host: &Host) -> String {
    let show = host.home.path().join("show");
    fs::write(&show, "#!/bin/sh\necho \"<${LC_TROPS-none}>\"\n").unwrap();
    fs::set_permissions(&show, fs::Permissions::from_mode(0o755)).unwrap();
    show.display().to_string()
}

/// The first shell of a login, with its startup file. `$tty` in `env` is the
/// terminal of the shell.
fn login(host: &Host, shell: &str, env: &str, more: &str) -> Screen {
    let home = host.home.path().display();
    let rc = format!("PS1='ready> '\neval \"$('{TROPS}' shell-init {shell})\"\n{more}\n");
    fs::write(host.home.path().join(format!(".{shell}rc")), rc).unwrap();
    let start = match shell {
        "zsh" => "zsh -d -i".to_owned(),
        _ => format!("bash --noprofile --rcfile '{home}/.bashrc' -i"),
    };
    let mut command = host.command("sh");
    command.args(["-c", &format!("tty=$(tty); {env} exec {start}")]);
    command.env("TERM", "xterm");
    Screen::new(command)
}

/// What such a shell shows until it is ready.
fn shown_at_login(host: &Host, shell: &str, env: &str, more: &str) -> (String, Screen) {
    let mut screen = login(host, shell, env, more);
    let shown = screen.wait_for("ready> ");
    (shown, screen)
}

fn from_ssh(value: &str) -> String {
    format!("export SSH_TTY=$tty LC_TROPS='{value}';")
}

fn session(log: &[Record]) -> &Session {
    match &log[0].details {
        Details::Session(session) => session,
        other => panic!("not a session: {other:?}"),
    }
}

#[test]
fn the_value_follows_the_tags() {
    for shell in SHELLS {
        let host = Host::new();
        let show = add_show(&host);
        let other = format!("sh -c '\"{TROPS}\" tag --id $TROPS_SESSION other' >/dev/null");

        let run = host.shell(
            shell,
            &format!(
                "{show}\ntrops on\n{show}\ntrops tag 'app#12' b\n{show}\n\
                 trops tag --remove b\n{show}\n{other}\n{show}\n\
                 trops tag --clear\n{show}\ntrops tag c; {show}\n\
                 trops off\n{show}"
            ),
        );

        let id = host.logs()[0][0].id.session.to_string();
        let shown: Vec<_> = run.out.lines().filter(|l| l.starts_with('<')).collect();
        let tags = |tags: &str| format!("<{id}:{tags}>");
        let expected = [
            "<none>".to_owned(),
            tags("[]"),
            tags(r#"["app#12","b"]"#),
            tags(r#"["app#12"]"#),
            tags(r#"["app#12","other"]"#),
            tags("[]"),
            tags(r#"["c"]"#),
            "<none>".to_owned(),
        ];
        assert_eq!(shown, expected, "{shell}: {}", run.err);
    }
}

/// Someone else changes the tags while the shell waits for a command.
#[test]
fn the_value_is_right_at_the_start_of_a_command() {
    for shell in SHELLS {
        let host = Host::new();
        let show = add_show(&host);
        let mut screen = terminal(&host, shell);
        let id = host.logs()[0][0].id.session.to_string();
        screen.type_keys("true one\r");
        screen.wait_for("ready> ");

        for tag in ["app#1", "app#2"] {
            let mut change = host.command(TROPS);
            change.args(["tag", "--id", &id, tag]);
            assert!(change.output().unwrap().status.success());
            screen.type_keys(&format!("{show}\r"));
            screen.wait_for(&format!("\"{tag}\"]>"));
            screen.wait_for("ready> ");
        }

        // Also for lines that run without a prompt in between.
        let shown = screen.paste(&format!("trops tag 'app#3'\n{show}"));
        assert_contains(&shown, &format!("<{id}:[\"app#3\"]>"));
    }
}

#[test]
fn a_login_turns_trops_on_with_the_tags() {
    for shell in SHELLS {
        let host = Host::new();
        let show = add_show(&host);

        let (shown, mut screen) = shown_at_login(&host, shell, &from_ssh(PASSED_ON), "");

        let id = host.logs()[0][0].id.session.to_string();
        let message =
            format!("trops is on after this login with SSH. Session: {id}, tags: app#12, b\r\n");
        assert_contains(&shown, &message);
        // The next host gets this session, and not the one before it.
        screen.type_keys(&format!("{show}\r"));
        screen.wait_for(&format!("<{id}:[\"app#12\",\"b\"]>"));
        screen.wait_for("ready> ");

        // It stays off, also if the startup file is read again.
        let rc = host.home.path().join(format!(".{shell}rc"));
        screen.type_keys(&format!("trops off; . '{}'\r", rc.display()));
        screen.wait_for("trops is off");
        screen.wait_for("ready> ");
        screen.type_keys(&format!("{show}\r"));
        screen.wait_for("<none>");
        screen.wait_for("ready> ");

        let logs = host.logs();
        assert_eq!(logs.len(), 1);
        let first = session(&logs[0]);
        assert_eq!(first.ssh_from, Some("k7m2q9x4".parse().unwrap()));
        assert_eq!(first.parent, None);
        assert_eq!(first.workspace, None);
        assert!(logs[0].len() > 1);
        assert!(logs[0].iter().all(|record| record.tags == ["app#12", "b"]));
    }
}

#[test]
fn a_login_without_tags_and_with_trops_on_in_the_startup_file() {
    for shell in SHELLS {
        let host = Host::new();

        let env = from_ssh("k7m2q9x4:[]");
        let (shown, mut screen) = shown_at_login(&host, shell, &env, "trops on; echo code=$?");

        assert_contains(&shown, ", no tags\r\n");
        assert_contains(&shown, "code=0");
        assert!(!shown.contains("already on"), "{shown}");
        // Later, it is a mistake as always.
        screen.type_keys("trops on\r");
        screen.wait_for("already on");
        assert_eq!(host.logs().len(), 1);
    }
}

#[test]
fn a_shell_that_is_not_the_login_stays_off() {
    let set = |more: &str| format!("{} export {more};", from_ssh(PASSED_ON));
    for shell in SHELLS {
        for env in [
            format!("export LC_TROPS='{PASSED_ON}';"),
            // In tmux.
            set("SSH_TTY=/dev/other"),
            // Below a shell that records.
            set("TROPS_SESSION=p3w8d5nh"),
            set("SUDO_USER=user1"),
            set("CLAUDE_CODE_SESSION_ID=d0677bb8"),
        ] {
            let host = Host::new();
            let show = add_show(&host);

            let (shown, mut screen) = shown_at_login(&host, shell, &env, "");

            assert!(!shown.contains("trops"), "{shell}, {env}: {shown}");
            // Such a shell does not record, so it passes nothing on.
            screen.type_keys(&format!("{show}\r"));
            screen.wait_for("<none>");
            assert!(host.logs().is_empty(), "{shell}, {env}");
        }
    }
}

/// `ssh host1 some-command`, scp and rsync. Bash reads its startup file there.
#[test]
fn commands_without_an_interactive_shell_are_left_alone() {
    for shell in SHELLS {
        for option in ["-c", "-ic"] {
            let host = Host::new();
            // On Linux, zsh can ask questions at its start: without any startup
            // file, and in the file for all users, which `-d` leaves out.
            fs::write(host.home.path().join(".zshrc"), "").unwrap();
            let init = format!("eval \"$('{TROPS}' shell-init {shell})\"; echo done");
            let start = if shell == "zsh" { "zsh -d" } else { shell };
            let mut command = host.command("sh");
            let env = from_ssh(PASSED_ON);
            command.args([
                "-c",
                &format!("tty=$(tty); {env} exec {start} {option} \"$1\""),
                "sh",
            ]);
            command.arg(init).env("ZDOTDIR", host.home.path());
            let mut screen = Screen::new(command);

            let shown = screen.wait_for("done");
            assert!(!shown.contains("trops"), "{shell} {option}: {shown}");
            assert!(host.logs().is_empty());
        }
    }
}

#[test]
fn a_bad_value_only_gives_a_message() {
    for shell in SHELLS {
        for value in [
            "en_US.UTF-8",
            "$(touch hacked)",
            r#"k7m2q9x4:["a\u001b[2J"]"#,
            r#"k7m2q9x4:["a b"]"#,
        ] {
            let host = Host::new();
            let (shown, mut screen) = shown_at_login(&host, shell, &from_ssh(value), "");
            assert_contains(&shown, "not turned on after this login with SSH");
            assert!(!shown.contains(value), "{shown}");
            screen.type_keys("echo still $((40 + 2))\r");
            screen.wait_for("still 42");
            assert!(host.logs().is_empty());
        }

        // A good value is never run either.
        let host = Host::new();
        let value = r#"k7m2q9x4:["$(touch${IFS}hacked)","`touch${IFS}hacked`"]"#;
        let (shown, mut screen) = shown_at_login(&host, shell, &from_ssh(value), "");
        assert_contains(
            &shown,
            "tags: $(touch${IFS}hacked), `touch${IFS}hacked`\r\n",
        );
        screen.type_keys("true one\r");
        screen.wait_for("ready> ");
        assert!(!host.home.path().join("hacked").exists());
    }
}

#[test]
fn a_host_without_trops_setup_only_gives_a_message() {
    for shell in SHELLS {
        let host = Host {
            home: tempfile::TempDir::new().unwrap(),
        };
        let (shown, _screen) = shown_at_login(&host, shell, &from_ssh(PASSED_ON), "");
        assert_contains(&shown, "not turned on after this login with SSH");
        assert_contains(&shown, "trops setup");
        assert!(!host.dir().exists());
    }
}

/// Some programs look at all variables that start with `LC_`.
#[test]
fn programs_do_not_warn_about_the_name() {
    for (program, args) in [
        ("perl", ["-e", "use POSIX; setlocale(LC_ALL, ''); print 1"]),
        ("bash", ["-c", "echo 1"]),
        ("zsh", ["-fc", "echo 1"]),
        ("sh", ["-c", "locale >/dev/null; echo 1"]),
    ] {
        let mut command = Command::new(program);
        command.args(args).env_clear();
        command.env("PATH", std::env::var_os("PATH").unwrap());
        command.env("LC_TROPS", PASSED_ON);
        let output = command.output().unwrap();
        assert_eq!(String::from_utf8_lossy(&output.stderr), "", "{program}");
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "1");
    }
}
