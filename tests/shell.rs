//! Runs real shells with the setup from `trops shell-init`.

mod common;

use std::fs;
use std::path::Path;

use common::{Host, SHELLS, TROPS, assert_contains, commands, lines};
use trops::record::Details;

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
        assert_contains(&run.out, "Usage: trops on [OPTIONS] [WORKSPACE]");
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

#[test]
fn a_copy_of_the_functions_without_the_variables_works() {
    let bin = Path::new(TROPS).parent().unwrap().display();
    let path = format!("{bin}:{}", std::env::var("PATH").unwrap());
    for shell in SHELLS {
        let host = Host::new();
        host.shell(shell, "trops on\ntrops tag 'app#12'\ntrue one");
        let session = host.logs()[0][0].id.session.to_string();

        // As in the shells that an AI tool starts from this one.
        let run = host.shell_with(
            shell,
            &[("PATH", &path), ("TROPS_SESSION", &session)],
            "unset __trops_program __trops_session\n\
             trops log\necho \"log=$?\"\n\
             trops status\necho \"status=$?\"\n\
             trops on\necho \"on=$?\"\n\
             trops off\necho \"off=$?\"",
        );

        assert_contains(&run.out, "true one");
        assert_contains(&run.out, "log=0");
        assert_contains(
            &run.out,
            &format!("{session}, of the shell that started this one"),
        );
        assert_contains(&run.out, "status=0");
        // These need the whole setup. They explain it, and change nothing.
        assert_contains(&run.err, "this shell is not set up");
        assert_contains(&run.out, "on=1");
        assert_contains(&run.out, "off=1");
        assert_eq!(host.logs().len(), 1);
    }
}

#[test]
fn commands_are_recorded_as_typed() {
    let typed = [
        r#"echo  "two  spaces"   'and $HOME' *"#,
        r"printf '%s\n' a\ b | cat > out.txt; true && echo {1..3}",
        "x=$(echo 'inner *') ; echo \"$x\"",
        "(cd / && ls -d *) >/dev/null # comment",
        "echo '日本語' `echo back`",
        "sudo-is-not-here --flag=-1",
        "for i in 1 2; do echo $i; done",
    ];
    for shell in SHELLS {
        let host = Host::new();
        let run = host.shell(
            shell,
            &format!(
                "setopt interactivecomments 2>/dev/null\ntrops on\n{}\ntrops off\necho later",
                typed.join("\n")
            ),
        );
        assert_eq!(lines(&host), typed, "{shell}: {}", run.err);
    }
}

#[test]
fn directory_exit_code_and_duration() {
    for shell in SHELLS {
        let host = Host::new();
        host.shell(
            shell,
            "trops on\nmkdir sub\ncd sub\n(exit 3)\nsleep 0.3\nfalse",
        );

        let commands = commands(&host);
        let end = |index: usize| commands[index].cwd.rsplit('/').next().unwrap().to_owned();
        assert_ne!(end(0), "sub");
        // The directory where the command was started.
        assert_ne!(end(1), "sub");
        assert_eq!(end(2), "sub");
        let codes: Vec<i32> = commands.iter().map(|command| command.exit).collect();
        assert_eq!(codes, [0, 0, 3, 0, 1], "{shell}");
        assert!(
            (300..5000).contains(&commands[3].ms.unwrap()),
            "{shell}: {}",
            commands[3].ms.unwrap()
        );
        assert!(commands[2].ms.unwrap() < 300, "{shell}: {commands:?}");
    }
}

#[test]
fn empty_lines_are_not_recorded_but_repeated_ones_are() {
    for (shell, setting) in [
        ("zsh", "setopt hist_ignore_dups hist_ignore_space"),
        ("zsh", "setopt hist_ignore_all_dups"),
        ("bash", "HISTCONTROL=ignoreboth"),
        ("bash", "HISTCONTROL=ignorespace"),
        ("bash", "HISTCONTROL=ignoredups:erasedups"),
        ("bash", "unset HISTCONTROL"),
    ] {
        let host = Host::new();
        let run = host.shell(
            shell,
            &format!("{setting}\ntrops on\necho a\n\n\necho a\n\necho b\necho a\necho a\ntrops off\necho \"[${{HISTCONTROL-unset}}]\"\nhistory"),
        );
        assert_eq!(
            lines(&host),
            ["echo a", "echo a", "echo b", "echo a", "echo a"],
            "{shell} {setting}: {}",
            run.err
        );
        if let Some((_, value)) = setting.split_once("HISTCONTROL=") {
            assert_contains(&run.out, &format!("[{value}]"));
            // The history looks as if trops had not been there.
            let kept = run
                .out
                .lines()
                .filter(|line| line.ends_with("  echo a"))
                .count();
            let expected = match value {
                "ignoreboth" => 2,
                "ignorespace" => 4,
                _ => 1,
            };
            assert_eq!(kept, expected, "{setting}:\n{}", run.out);
        }
    }
}

/// People start a line with a space to keep it out of the history.
#[test]
fn lines_kept_out_of_the_history_are_not_recorded() {
    for (shell, setting) in [
        ("zsh", "setopt hist_ignore_space"),
        ("bash", "HISTCONTROL=ignoreboth"),
        ("bash", "HISTCONTROL=ignorespace"),
    ] {
        let host = Host::new();
        host.shell(
            shell,
            &format!("{setting}\ntrops on\necho a\n echo hidden\necho b"),
        );
        assert_eq!(lines(&host), ["echo a", "echo b"], "{shell} {setting}");
    }
}

#[test]
fn secrets_are_masked() {
    for shell in SHELLS {
        let host = Host::new();
        host.shell(shell, "trops on\necho --password hunter2");
        assert_eq!(lines(&host), ["echo --password [masked]"]);
        let id = host.logs()[0][0].id.session.to_string();
        let log = fs::read_to_string(host.dir().join(format!("live/{id}.jsonl"))).unwrap();
        assert!(!log.contains("hunter2"));
    }
}

#[test]
fn a_failure_in_trops_does_not_break_the_shell() {
    for shell in SHELLS {
        let host = Host::new();
        let run = host.shell(
            shell,
            "trops on\nrm -r \"$TROPS_DIR\"\necho one\nfalse\necho \"code=$?\"\ntrops off",
        );
        assert_contains(&run.out, "one");
        assert_contains(&run.out, "code=1");
        assert_contains(&run.out, "trops is off");
        assert_eq!(
            run.err.matches("was not fully recorded").count(),
            1,
            "{}",
            run.err
        );
    }
}

/// Hooks that were there before see the same exit code, with trops on and
/// after it is off.
#[test]
fn other_hooks_keep_working() {
    for (shell, setting) in [
        (
            "zsh",
            "mine() { print \"hook:$?\" }; pre() { print pre }; precmd_functions=(mine); preexec_functions=(pre)",
        ),
        ("bash", "PS0='pre\\n'; PROMPT_COMMAND='echo \"hook:$?\"'"),
        (
            "bash",
            "PS0='pre\\n'; PROMPT_COMMAND=('echo \"hook:$?\"' 'echo second')",
        ),
    ] {
        let host = Host::new();
        let run = host.shell(
            shell,
            &format!("{setting}\n(exit 4)\ntrops on\n(exit 5)\ntrops off\n(exit 6)"),
        );
        for code in 4..=6 {
            assert_contains(&run.out, &format!("hook:{code}"));
        }
        // Bash prints PS0 to the error output.
        let shown = (run.out.clone() + &run.err)
            .lines()
            .filter(|line| line.ends_with("pre"))
            .count();
        assert!(shown >= 5, "{shell}: {shown}\n{}\n{}", run.out, run.err);
        assert_eq!(lines(&host), ["(exit 5)"]);
    }
}

#[test]
fn nothing_is_left_after_off() {
    for (shell, show) in [
        (
            "zsh",
            "echo \"[$precmd_functions$preexec_functions]\"; typeset +m '__trops_*' | grep -v -e program -e setup",
        ),
        (
            "bash",
            "echo \"[$PROMPT_COMMAND$PS0]\"; compgen -v __trops_ | grep -v -e program -e setup -e ps0 -e empty",
        ),
    ] {
        let host = Host::new();
        let run = host.shell(
            shell,
            &format!("trops on\necho a\ntrops off\n{show}\necho end"),
        );
        assert_contains(&run.out, "[]\nend");
    }
}

/// A shell keeps the setup from its start, also after an update.
#[test]
fn a_shell_from_before_an_update_gets_a_warning() {
    const WARNING: &str = "this shell still has the setup of another version of trops";
    for shell in SHELLS {
        let host = Host::new();
        let lines = "trops on\ntrops status\necho recorded\ntrops off\ntrops status";
        let run = host.shell(shell, lines);
        assert!(!run.err.contains(WARNING), "{}", run.err);

        for old in [
            // Another one, and one that does not say anything.
            "__trops_setup=000000000000",
            "eval \"$(typeset -f trops __trops_start | sed 's/TROPS_SHELL_SETUP=[^ ]* //')\"",
        ] {
            let host = Host::new();
            let run = host.shell(shell, &format!("{old}\n{lines}"));
            let expected = if old.starts_with("eval") { 2 } else { 3 };
            let count = run.err.matches(WARNING).count();
            assert_eq!(count, expected, "{shell} {old}: {}", run.err);
            assert_contains(&common::lines(&host).join("\n"), "echo recorded");
        }
    }
}
