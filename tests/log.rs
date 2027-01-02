//! `trops log` for real sessions.

mod common;

use std::fs;

use common::{Host, SHELLS, TROPS, assert_contains, without_time};

fn log(host: &Host, args: &[&str]) -> (String, String) {
    let output = host.command(TROPS).arg("log").args(args).output().unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (text(output.stdout), text(output.stderr))
}

/// Without the first two columns, which hold the time and the ID.
fn rows(table: &str) -> Vec<String> {
    let rows = table.lines().skip(1);
    rows.map(|line| without_time(line).split_once(' ').unwrap().1)
        .map(|line| line.trim().to_owned())
        .collect()
}

#[test]
fn the_time_of_a_row_is_left_out() {
    for (line, rest) in [
        ("23:59  1 dir/g", "1 dir/g"),
        ("12-30 23:59  1 dir/g", "1 dir/g"),
        (
            "2026-12-30 23:59:01  k7m2q9x4-2  echo a",
            "k7m2q9x4-2  echo a",
        ),
        ("          12-2  echo 10:00", "12-2  echo 10:00"),
    ] {
        assert_eq!(without_time(line), rest);
    }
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
        assert_contains(
            &message,
            "3 small commands are not shown. Use --small to see them.",
        );

        let (table, message) = log(&host, &["--small"]);
        assert_eq!(table.lines().count(), 6, "{table}");
        assert_contains(&table, "  2   ls\n");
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

/// Two people-made sessions and one of an AI, on two hosts.
fn sample() -> Host {
    let host = Host::new();
    let logs = [
        r##"{"v":1,"id":"aaaa-1","time":"2026-12-01T01:00:00Z","kind":"session","actor":{"type":"human"},"tags":[],"host":"host1","workspace":null,"user":"user1","parent":null}
{"v":1,"id":"aaaa-2","time":"2026-12-01T01:01:00Z","kind":"command","actor":{"type":"human"},"tags":["app#12"],"cwd":"/","command":"make a","exit":0,"ms":1}
{"v":1,"id":"aaaa-3","time":"2026-12-01T01:02:00Z","kind":"command","actor":{"type":"human"},"tags":[],"cwd":"/","command":"echo `a|b` | sort @user1","exit":2,"ms":1}
{"v":1,"id":"aaaa-4","time":"2026-12-01T01:02:01Z","kind":"file","actor":{"type":"human"},"tags":[],"of":"aaaa-3","path":"/etc/a","change":"modified","before":{"blob":"1","owner":"root","group":"root","mode":"0644"},"after":{"blob":"2","owner":"root","group":"root","mode":"0600"}}
{"v":1,"id":"aaaa-5","time":"2026-12-01T01:03:00Z","kind":"command","actor":{"type":"human"},"tags":[],"cwd":"/","command":"ls","exit":0,"ms":1}
"##,
        r##"{"v":1,"id":"bbbb-1","time":"2026-12-02T01:00:00Z","kind":"session","actor":{"type":"ai","tool":"some-agent"},"tags":[],"host":"host2","workspace":"work","user":"user1","parent":"aaaa"}
{"v":1,"id":"bbbb-2","time":"2026-12-02T01:01:00Z","kind":"command","actor":{"type":"ai","tool":"some-agent"},"tags":["app#12"],"cwd":"/","command":"make b","exit":0,"ms":1}
{"v":1,"id":"bbbb-3","time":"2026-12-02T01:02:00Z","kind":"tag","actor":{"type":"human"},"tags":[],"of":"aaaa-3","add":["app#12"]}
"##,
        r##"{"v":1,"id":"cccc-1","time":"2026-12-03T01:00:00Z","kind":"session","actor":{"type":"human"},"tags":[],"host":"host1","workspace":null,"user":"user1","parent":null}
{"v":1,"id":"cccc-2","time":"2026-12-03T01:01:00Z","kind":"command","actor":{"type":"human"},"tags":[],"cwd":"/","command":"make c","exit":0,"ms":1}
"##,
    ];
    for log in logs {
        let name = log[14..18].to_owned() + ".jsonl";
        std::fs::write(host.dir().join("live").join(name), log).unwrap();
    }
    host
}

/// The numbers of the records in the JSON output.
fn ids(host: &Host, args: &[&str]) -> Vec<String> {
    let (json, _) = log(host, &[&["--json"], args].concat());
    json.lines()
        .map(|line| {
            let line: serde_json::Value = serde_json::from_str(line).unwrap();
            line["id"].as_str().unwrap().to_owned()
        })
        .collect()
}

#[test]
fn filters_work_alone_and_together() {
    let host = sample();
    let cases: &[(&[&str], &[&str])] = &[
        (&[], &["cccc-2"]),
        (&["--session", "aaaa"], &["aaaa-2", "aaaa-3", "aaaa-4"]),
        (
            &["--session", "aaaa", "--all"],
            &["aaaa-2", "aaaa-3", "aaaa-4", "aaaa-5"],
        ),
        (
            &["--session", "aaaa", "--small"],
            &["aaaa-2", "aaaa-3", "aaaa-4", "aaaa-5"],
        ),
        (
            &["--tag", "app#12", "--all"],
            &["aaaa-2", "aaaa-3", "aaaa-4", "bbbb-2"],
        ),
        (
            &["--host", "host1", "-a"],
            &["aaaa-2", "aaaa-3", "aaaa-4", "aaaa-5", "cccc-2"],
        ),
        // Alone, one of them is about all sessions, and the other is not.
        (
            &["--all"],
            &["aaaa-2", "aaaa-3", "aaaa-4", "aaaa-5", "bbbb-2", "cccc-2"],
        ),
        (&["--small"], &["cccc-2"]),
        (&["--all", "--limit", "2"], &["bbbb-2", "cccc-2"]),
        // One of these was tagged afterwards, from another session.
        (
            &["--tag", "app#12"],
            &["aaaa-2", "aaaa-3", "aaaa-4", "bbbb-2"],
        ),
        (&["--by", "ai"], &["bbbb-2"]),
        (&["--host", "host2"], &["bbbb-2"]),
        (
            &["--by", "human"],
            &["aaaa-2", "aaaa-3", "aaaa-4", "cccc-2"],
        ),
        (&["--since", "2026-12-02"], &["bbbb-2", "cccc-2"]),
        (&["--since", "2026-12-02", "--by", "human"], &["cccc-2"]),
        // A day alone is meant with all of its work.
        (&["--until", "2026-12-01"], &["aaaa-2", "aaaa-3", "aaaa-4"]),
        (
            &["--since", "2026-12-02", "--until", "2026-12-02"],
            &["bbbb-2"],
        ),
        (&["--until", "2026-11-30"], &[]),
        (&["--until", "2026-12-02 00:00", "--by", "ai"], &[]),
        (&["--tag", "app#12", "--limit", "1"], &["bbbb-2"]),
        (
            &["--tag", "app#12", "--host", "host1", "--limit", "1"],
            &["aaaa-3", "aaaa-4"],
        ),
        (&["--session", "aaaa", "--tag", "other"], &[]),
    ];
    for (args, expected) in cases {
        assert_eq!(ids(&host, args), *expected, "{args:?}");
    }

    let (_, message) = log(&host, &["--tag", "app#12", "--limit", "1"]);
    assert_contains(&message, "2 earlier rows are not shown");
    let (table, message) = log(&host, &["--session", "dddd"]);
    assert_eq!(table, "");
    assert_contains(&message, "there is no session dddd");
    for wrong in [
        &["--since", "soon"] as &[&str],
        &["--until", "soon"],
        &["--since", "2026-12-02", "--until", "2026-12-01"],
        &["--since", "1h", "--until", "2h"],
        &["--until", "1h", "--unread"],
        &["--limit", "0"],
        &["--by", "me"],
        &["--json", "--markdown"],
    ] {
        assert_eq!(log(&host, wrong).0, "", "{wrong:?}");
    }
}

/// Also in a shell that has a tag, or other sessions connected to it.
#[test]
fn all_is_the_work_of_everyone() {
    let host = sample();
    let run = host.shell(
        "zsh",
        "trops on\ntrops tag other\necho mine\necho start\ntrops log --all\necho middle\ntrops log --all --this-session",
    );
    let (all, own) = run.out.split_once("middle\n").unwrap();
    let all = all.split_once("start\n").unwrap().1;
    for text in [
        "make a",
        "  ls",
        "make b",
        "some-agent",
        "host2",
        "make c",
        "echo mine",
    ] {
        assert_contains(all, text);
    }
    assert_contains(own, "echo mine");
    assert_contains(own, "trops tag other");
    assert!(!own.contains("make"), "{own}");
    assert!(!run.err.contains("This is the work"), "{}", run.err);
    assert!(!run.err.contains("not shown"), "{}", run.err);

    // The list does not get longer than usual, unless someone chooses the work.
    let lines: String = (0..60).map(|n| format!("echo n{n}\n")).collect();
    host.shell("zsh", &format!("trops on\n{lines}"));
    let (table, message) = log(&host, &["--all"]);
    assert_eq!(rows(&table).len(), 50, "{table}");
    assert_contains(
        &message,
        "earlier rows are not shown. Use --limit <NUMBER> to see more.",
    );
    assert!(rows(&log(&host, &["--all", "--since", "2026-12-01"]).0).len() > 60);
}

/// Whoever has set a tag sees all work on that task.
#[test]
fn the_tags_of_the_session_choose_the_work() {
    let host = sample();
    let tags = |json: &str| {
        let state = host.dir().join("state/tags");
        fs::create_dir_all(&state).unwrap();
        fs::write(state.join("cccc.json"), json).unwrap();
    };
    let run = |args: &[&str]| {
        let mut command = host.command(TROPS);
        command.args(["log", "--json"]).args(args);
        let output = command.env("TROPS_SESSION", "cccc").output().unwrap();
        let text = |bytes| String::from_utf8(bytes).unwrap();
        let ids = text(output.stdout);
        let ids = ids.lines().map(|line| {
            let line: serde_json::Value = serde_json::from_str(line).unwrap();
            line["id"].as_str().unwrap().to_owned()
        });
        (ids.collect::<Vec<_>>(), text(output.stderr))
    };
    let own = ["cccc-2"];
    let task = ["aaaa-2", "aaaa-3", "aaaa-4", "bbbb-2"];

    // Without a tag, it is this session.
    tags("[]");
    assert_eq!(run(&[]), (own.map(String::from).to_vec(), String::new()));

    // Also the work of an AI, and what was tagged afterwards.
    tags(r#"["app#12"]"#);
    let (ids, message) = run(&[]);
    assert_eq!(ids, task);
    assert_contains(&message, "This is the work with app#12 from all sessions.");
    assert_contains(
        &message,
        "One row of this session without app#12 is not shown. Use --this-session",
    );

    // Any of several tags is enough.
    tags(r#"["other", "app#12"]"#);
    let (ids, message) = run(&[]);
    assert_eq!(ids, task);
    assert_contains(&message, "the work with other or app#12 from");

    // Whatever is asked for goes first.
    for args in [
        &["--this-session"] as &[&str],
        &["--session", "cccc"],
        &["--since", "2026-12-02", "--by", "human"],
    ] {
        assert_eq!(run(args), (own.map(String::from).to_vec(), String::new()));
    }
    assert_eq!(run(&["--this-session", "--tag", "app#12"]).0, [""; 0]);
    let (_, message) = log(&host, &["--this-session"]);
    assert_contains(&message, "not on in this shell");
}

#[test]
fn a_long_task_shows_its_newest_rows() {
    let host = Host::new();
    let mut lines = "trops on\necho before\ntrops tag 'app#12'\n".to_owned();
    for number in 1..=52 {
        lines += &format!("echo n{number}.\n");
    }
    let count = |table: &str| table.matches("echo n").count();

    let run = host.shell("bash", &format!("{lines}trops log"));
    assert_eq!(count(&run.out), 50, "{}", run.out);
    assert!(!run.out.contains("echo n2."), "{}", run.out);
    assert_contains(
        &run.err,
        "2 earlier rows are not shown. Use --limit <NUMBER> to see more.",
    );
    assert_contains(&run.err, "One row of this session without app#12 is");

    let id = host.logs()[0][0].id.session.to_string();
    let run = |args: &[&str]| {
        let mut command = host.command(TROPS);
        command.arg("log").args(args).env("TROPS_SESSION", &id);
        String::from_utf8(command.output().unwrap().stdout).unwrap()
    };
    assert_eq!(count(&run(&["--limit", "60"])), 52);
    assert_eq!(count(&run(&["--limit", "3"])), 3);
    // Asked for by name, so it is not cut.
    assert_eq!(count(&run(&["--tag", "app#12"])), 52);
    let session = run(&["--this-session"]);
    assert_eq!(count(&session), 52);
    assert_contains(&session, "echo before");
}

/// Their IDs are random, so only the time can say who came first.
#[test]
fn sessions_that_take_turns_within_a_second() {
    let host = Host::new();
    let ids: Vec<String> = (0..2)
        .map(|_| {
            let on = host.command(TROPS).args(["on", "--print-session"]).output();
            String::from_utf8(on.unwrap().stdout).unwrap().trim().into()
        })
        .collect();
    let expected: Vec<String> = (0..12).map(|number| format!("turn {number}")).collect();
    for (text, id) in expected.iter().zip(ids.iter().cycle()) {
        let mut note = host.command(TROPS);
        note.args(["note", text]).env("TROPS_SESSION", id);
        assert!(note.status().unwrap().success());
    }
    let (json, _) = log(&host, &["--since", "1h", "--json"]);
    let found: Vec<String> = json
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .map(|record| record["text"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(found, expected, "{json}");
}

/// An AI that was started from this shell, and other work at the same time.
#[test]
fn without_a_tag_the_connected_work_is_shown() {
    let host = Host::new();
    let on = |parent: &str, args: &[&str]| {
        let mut on = host.command(TROPS);
        on.args(["on", "--print-session"]).args(args);
        let output = on.env("TROPS_SESSION", parent).output().unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    let run = |session: &str, args: &[&str]| {
        let mut command = host.command(TROPS);
        let output = command.args(args).env("TROPS_SESSION", session).output();
        let output = output.unwrap();
        assert!(output.status.success(), "{args:?}");
        let text = |bytes| String::from_utf8(bytes).unwrap();
        (text(output.stdout), text(output.stderr))
    };
    let shell = on("", &[]);
    run(&shell, &["note", "by me"]);
    // With nothing connected, it is only this session, without a message.
    let (alone, message) = run(&shell, &["log"]);
    assert_contains(&alone, "  2 ");
    assert!(!alone.contains(" BY "), "{alone}");
    assert_eq!(message, "");

    let ai = on(&shell, &["--by", "ai", "--tool", "some-agent"]);
    run(&ai, &["note", "by the AI"]);
    let other = on("", &[]);
    run(&other, &["note", "in parallel"]);

    let (table, message) = run(&shell, &["log"]);
    for part in [" BY ", "by me", "by the AI", "human", "some-agent"] {
        assert_contains(&table, part);
    }
    assert!(!table.contains("in parallel"), "{table}");
    assert_eq!(
        message,
        "This is the work of this session and of the ones connected to it. Use --this-session to see only this session.\n"
    );
    assert_eq!(run(&ai, &["log"]).0, table);
    assert_eq!(run(&shell, &["log", "--ssh"]), (table, String::new()));
    let (json, _) = run(&shell, &["log", "--json"]);
    assert_eq!(json.lines().count(), 2, "{json}");
    assert_eq!(
        run(&shell, &["log", "--this-session"]),
        (alone, String::new())
    );

    // Only one of the two.
    let (table, _) = run(&shell, &["log", "--ssh", "--by", "ai"]);
    assert_contains(&table, "by the AI");
    assert!(!table.contains("by me"), "{table}");

    // A tag goes first, and --ssh goes before it.
    run(&shell, &["tag", "--id", &shell, "app#12"]);
    let (table, message) = run(&shell, &["log"]);
    assert_contains(&table, "by me");
    assert!(!table.contains("by the AI"), "{table}");
    assert!(!message.contains("connected"), "{message}");
    assert_contains(&run(&shell, &["log", "--ssh"]).0, "by the AI");
}

#[test]
fn a_long_session_shows_its_newest_rows() {
    let host = Host::new();
    let mut lines = "trops on\n".to_owned();
    for number in 1..=52 {
        lines += &format!("echo n{number}.\n");
    }
    let run = host.shell(
        "bash",
        &format!("{lines}trops log\ntrops log --this-session"),
    );
    assert_eq!(run.out.matches("echo n").count(), 50 + 52, "{}", run.out);
    assert_contains(
        &run.err,
        "2 earlier rows are not shown. Use --limit <NUMBER> to see more.",
    );
}

/// Written out in full, because other programs depend on it.
#[test]
fn json_is_the_log_with_all_tags_and_the_host() {
    let host = sample();
    assert_eq!(
        log(&host, &["--json", "--session", "aaaa", "--limit", "1"]).0,
        r##"{"v":1,"id":"aaaa-3","time":"2026-12-01T01:02:00Z","kind":"command","actor":{"type":"human"},"tags":["app#12"],"cwd":"/","command":"echo `a|b` | sort @user1","exit":2,"ms":1,"host":"host1","workspace":null}
{"v":1,"id":"aaaa-4","time":"2026-12-01T01:02:01Z","kind":"file","actor":{"type":"human"},"tags":["app#12"],"of":"aaaa-3","path":"/etc/a","change":"modified","before":{"blob":"1","owner":"root","group":"root","mode":"0644"},"after":{"blob":"2","owner":"root","group":"root","mode":"0600"},"host":"host1","workspace":null}
"##
    );
}

#[test]
fn markdown_can_be_pasted() {
    let host = sample();
    let output = host
        .command(TROPS)
        .args(["log", "--markdown", "--tag", "app#12"])
        .env("TZ", "Asia/Tokyo")
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        r"| Time | Host | By | Exit | Command | Files |
| --- | --- | --- | --- | --- | --- |
| 2026-12-01 10:01 +09:00 | `host1` | `human` | 0 | `make a` |  |
| 2026-12-01 10:02 +09:00 | `host1` | `human` | 2 | `` echo `a\|b` \| sort @user1 `` | `/etc/a` (modified, root:root 0644 → 0600) |
| 2026-12-02 10:01 +09:00 | `host2` | `some-agent` | 0 | `make b` |  |
"
    );
}

/// A person and an AI in one table.
#[test]
fn who_did_the_work() {
    let host = Host::new();
    host.shell("bash", "trops on\necho one");
    host.shell("bash", "trops on --by ai --tool some-agent\necho two");
    let (table, _) = log(&host, &["--since", "1d"]);
    assert_contains(table.lines().next().unwrap(), "  BY  ");
    assert_contains(&table, "  human       echo one\n");
    assert_contains(&table, "  some-agent  echo two\n");
    let (table, _) = log(&host, &["--since", "1d", "--markdown"]);
    assert_contains(&table, "| Time | By | Exit |");
    assert_contains(&table, "| `some-agent` | 0 | `echo two` |");
    for by in ["ai", "human"] {
        let (table, _) = log(&host, &["--by", by]);
        assert!(!table.contains(" BY "), "{table}");
    }
}

#[test]
fn small_commands_that_failed_are_shown() {
    for shell in SHELLS {
        let host = Host::new();
        host.shell(shell, "trops on\nls missing\nls\ncd missing\ncd .");
        let (table, message) = log(&host, &[]);
        assert_eq!(table.lines().count(), 3, "{table}");
        assert_contains(table.lines().next().unwrap(), "EXIT");
        assert_contains(&table, "ls missing\n");
        assert_contains(&table, "cd missing\n");
        assert_contains(&message, "2 small commands are not shown.");
    }
}
