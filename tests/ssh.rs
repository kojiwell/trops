//! What a login with SSH passes on, in `LC_TROPS`. There is no SSH here: a shell
//! gets the variables that the SSH server would set.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use common::{Host, SHELLS, Screen, TROPS, assert_contains, terminal};
use trops::record::{Details, Record, Session};

const PASSED_ON: &str = r#"k7m2q9x4:["app#12","b"]"#;

/// Tells SSH to pass the value on, as the user would.
fn set_up_ssh(host: &Host, config: &str) {
    fs::create_dir_all(host.home.path().join(".ssh")).unwrap();
    fs::write(host.home.path().join(".ssh/config"), config).unwrap();
}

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
        set_up_ssh(&host, "Host *\n  SendEnv LC_TROPS\n");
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

/// Many systems pass on all of `LC_*`, so it must not exist there at all.
#[test]
fn without_the_name_in_the_users_ssh_configuration_there_is_no_value() {
    for shell in SHELLS {
        for config in [
            None,
            Some("Host *\n  SendEnv LANG LC_*\n"),
            Some("# SendEnv LC_TROPS\n"),
            Some("SendEnv -LC_TROPS\n"),
        ] {
            let host = Host::new();
            let show = add_show(&host);
            if let Some(config) = config {
                set_up_ssh(&host, config);
            }
            // At the prompt too, and if the shell exports all it sets.
            let at_prompt = match shell {
                "zsh" => format!("at_prompt() {{ {show}; }}; precmd_functions+=(at_prompt)"),
                _ => format!("PROMPT_COMMAND+=$'\\n{show}'"),
            };

            let run = host.shell(
                shell,
                &format!("set -a\ntrops on\n{at_prompt}\n{show}\ntrops tag a; {show}\n{show}"),
            );

            let shown: Vec<_> = run.out.lines().filter(|l| l.starts_with('<')).collect();
            assert!(shown.len() >= 6, "{shell}: {}", run.out);
            assert!(
                shown.iter().all(|l| *l == "<none>"),
                "{shell}, {config:?}: {shown:?}"
            );
            assert_eq!(host.logs()[0].last().unwrap().tags, ["a"], "{shell}");

            // The other side of a login only takes the value.
            let (shown, mut screen) = shown_at_login(&host, shell, &from_ssh(PASSED_ON), "");
            assert_contains(&shown, "tags: app#12, b");
            screen.type_keys(&format!("{show}\r"));
            screen.wait_for("<none>");
        }
    }
}

/// It is looked up when trops is turned on.
#[test]
fn a_change_of_the_ssh_configuration_counts_from_the_next_trops_on() {
    for shell in SHELLS {
        let host = Host::new();
        let show = add_show(&host);
        let run = host.shell(
            shell,
            &format!(
                "trops on\nmkdir .ssh; echo SendEnv LC_TROPS >.ssh/config\n{show}\n\
                 trops off\ntrops on\n{show}\nrm .ssh/config\ntrops off; trops on\n{show}"
            ),
        );
        let shown: Vec<_> = run.out.lines().filter(|l| l.starts_with('<')).collect();
        assert_eq!(shown.len(), 3, "{shell}: {}", run.err);
        assert_eq!((shown[0], shown[2]), ("<none>", "<none>"), "{shell}");
        assert!(shown[1].ends_with(":[]>"), "{shell}: {shown:?}");
    }
}

/// Someone else changes the tags while the shell waits for a command.
#[test]
fn the_value_is_right_at_the_start_of_a_command() {
    for shell in SHELLS {
        let host = Host::new();
        set_up_ssh(&host, "Host *\n  SendEnv LC_TROPS\n");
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
        set_up_ssh(&host, "Host *\n  SendEnv LC_TROPS\n");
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

#[test]
fn status_and_setup_say_whether_a_login_turns_trops_on() {
    const ADVICE: &str = "add SendEnv LC_TROPS to ~/.ssh/config";
    let setup = |host: &Host| {
        let output = host.command(TROPS).arg("setup").output().unwrap();
        String::from_utf8(output.stdout).unwrap()
    };
    let line = |out: &str| {
        let found = out.lines().find_map(|line| line.split_once("SSH:       "));
        found.unwrap_or_else(|| panic!("{out}")).1.to_owned()
    };
    for shell in SHELLS {
        let host = Host::new();
        assert_contains(&setup(&host), ADVICE);
        let mut screen = terminal(&host, shell);
        let mut status = |before: &str| {
            screen.type_keys(&format!("{before}trops status; echo end=$?\r"));
            let shown = screen.wait_for("end=0");
            screen.wait_for("ready> ");
            line(&shown)
        };
        let missing = "a login does not turn trops on there. Add SendEnv LC_TROPS to ~/.ssh/config";
        assert_eq!(status("").trim_end(), missing, "{shell}");
        // trops is still on from before.
        set_up_ssh(&host, "Host *\n  SendEnv LC_TROPS\n");
        assert_contains(&status(""), "yet. Run trops off, then trops on");
        let works = "a login turns trops on there, with the same tags";
        assert_eq!(status("trops off; trops on; ").trim_end(), works);
        assert_eq!(status("").trim_end(), works);
        assert_eq!(status("trops off; ").trim_end(), works);
        assert!(!setup(&host).contains(ADVICE));
    }

    // Nothing is passed on for an AI, so there is nothing to say.
    let host = Host::new();
    let mut on = host.command(TROPS);
    on.args(["on", "--by", "ai", "--tool", "some-agent"]);
    let id = on.arg("--print-session").output().unwrap().stdout;
    let mut status = host.command(TROPS);
    status.env("TROPS_SESSION", String::from_utf8(id).unwrap().trim());
    let shown = String::from_utf8(status.arg("status").output().unwrap().stdout).unwrap();
    assert_contains(&shown, "By:        AI (some-agent)");
    assert!(!shown.contains("SSH:"), "{shown}");
}
