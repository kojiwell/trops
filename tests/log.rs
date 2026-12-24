//! `trops log` for real sessions.

mod common;

use common::{Host, SHELLS, TROPS, assert_contains};

fn log(host: &Host, args: &[&str]) -> (String, String) {
    let output = host.command(TROPS).arg("log").args(args).output().unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (text(output.stdout), text(output.stderr))
}

/// Without the first column, which holds the time.
fn rows(table: &str) -> Vec<String> {
    let rows = table.lines().skip(1);
    rows.map(|line| line[10.min(line.len())..].trim().to_owned())
        .collect()
}

#[test]
fn small_commands_are_left_out() {
    for shell in SHELLS {
        let host = Host::new();
        let run = host.shell(shell, "trops on\nls\ncd .\necho a\npwd > f\ntrops log");
        // The table goes to a pipe, so nothing is cut.
        assert_contains(&run.out, "echo a");
        assert_contains(&run.err, "2 small commands are not shown.");

        let (table, message) = log(&host, &[]);
        let rows = rows(&table);
        assert_eq!(rows.len(), 2, "{table}");
        assert_eq!(rows[0], "echo a");
        assert!(rows[1].starts_with("pwd > f"), "{table}");
        assert_contains(&rows[1], "/f (created, ");
        assert_contains(&rows[1], " 0644)");
        assert_contains(&message, "3 small commands are not shown.");

        let (table, message) = log(&host, &["--all"]);
        assert_eq!(table.lines().count(), 6, "{table}");
        let session = host.logs()[0][0].id.session.to_string();
        assert_contains(&table, &format!("{session}-2"));
        assert_eq!(message, "");
    }
}

#[test]
fn the_session_of_the_shell_or_else_the_last_one() {
    let host = Host::new();
    let (table, message) = log(&host, &[]);
    assert_eq!(table, "");
    assert_contains(&message, "nothing was recorded yet");

    host.shell("zsh", "trops on\necho first");
    // Records have whole seconds.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    host.shell("zsh", "trops on\necho second");
    assert_eq!(rows(&log(&host, &[]).0), ["echo second"]);

    let run = host.shell("zsh", "trops on\ntrops log");
    assert_contains(&run.err, "Nothing to show.");
}

#[test]
fn it_is_fine_if_the_reader_stops_early() {
    let host = Host::new();
    host.shell("zsh", "trops on\necho a");
    let run = host.shell("bash", "trops log | true\necho \"${PIPESTATUS[0]}\"");
    assert_contains(&run.out, "0");
    assert!(!run.err.contains("panicked"), "{}", run.err);
}
