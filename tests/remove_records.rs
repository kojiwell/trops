//! `trops remove` deletes single records by their ID.

mod common;

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

use common::repo::{
    Stopper, assert_complete, copy_of, git, history, objects, records, run, shared, snapshot, text,
    trops,
};
use common::{Host, SHELLS, Screen, TROPS, assert_contains};
use serde_json::json;
use trops::git::{Repo, blob_id};
use trops::record::{Details, Record, Request};

/// One that no rule masks.
const SECRET: &str = "plum-words";

/// The record of the kind that is wanted with this text in it.
#[track_caller]
fn id_of(host: &Host, kind: &str, part: &str) -> String {
    let found = records(host).into_iter().find(|record| {
        let line = serde_json::to_value(record).unwrap();
        line["kind"] == kind && line.to_string().contains(part)
    });
    found
        .unwrap_or_else(|| panic!("no {kind} with {part}"))
        .id
        .to_string()
}

/// A request to Claude Code, and a command of it.
fn ask_claude(host: &Host, prompt: &str) {
    for event in [
        json!({"hook_event_name": "UserPromptSubmit", "prompt": prompt}),
        json!({"hook_event_name": "PostToolUse", "tool_name": "Bash", "tool_use_id": "1",
               "tool_input": {"command": "some-tool check"}}),
    ] {
        let mut event = event;
        event["session_id"] = json!("1");
        event["cwd"] = json!(host.home.path());
        let script = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/integrations/claude-code/hooks/record.sh"
        );
        let bin = Path::new(TROPS).parent().unwrap().display();
        let mut child = host
            .command("sh")
            .arg(script)
            .env("PATH", format!("{bin}:{}", std::env::var("PATH").unwrap()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let text = event.to_string();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
        assert!(child.wait_with_output().unwrap().status.success());
    }
}

/// Everything that trops has: its files as they are, and the content of Git.
#[track_caller]
fn assert_nowhere(host: &Host, part: &str) {
    for (path, content) in snapshot(host) {
        assert!(!text(&content).contains(part), "{}", path.display());
    }
    assert!(!objects(&host.dir().join("repo")).contains(part));
}

/// What should be left: all other records as they were.
#[track_caller]
fn assert_only_these_are_gone(before: Vec<Record>, after: Vec<Record>, ids: &[&String]) {
    let is_kept = |record: &Record| !ids.contains(&&record.id.to_string());
    let before: Vec<Record> = before.into_iter().filter(is_kept).collect();
    assert_eq!(after, before);
}

#[test]
fn nothing_is_left_of_what_was_not_sent() {
    for shell in SHELLS {
        for is_committed in [false, true] {
            let (_place, remote) = shared();
            // Without a shared repository, and with one that got nothing yet.
            let host = match is_committed {
                false => Host::new(),
                true => Host::named("host1", &remote),
            };
            let mut screen = common::terminal(&host, shell);
            let mut type_line = |line: &str| {
                screen.type_keys(&format!("{line}\n"));
                screen.wait_for("ready> ");
            };
            for line in [
                "trops tag a#1",
                "echo first",
                "echo plum-words >f",
                "trops capture -- echo plum-words",
                "trops note 'about plum-words'",
                "trops note other",
                "trops capture -- echo kept",
            ] {
                type_line(line);
            }
            ask_claude(&host, "Use plum-words here");
            if is_committed {
                run(&host, &["sync", "--dry-run"]);
                let here = objects(&host.dir().join("repo"));
                assert_contains(&here, "about plum-words");
            }
            let command = id_of(&host, "command", "echo plum-words >f");
            let captured = id_of(&host, "command", "capture -- echo plum-words");
            let output = id_of(&host, "output", &captured);
            let note = id_of(&host, "note", SECRET);
            let request = id_of(&host, "request", SECRET);
            // The line that wrote the note is another record, and is named.
            let wrote = id_of(&host, "command", "trops note 'about");
            for (one, other) in [(&note, &wrote), (&wrote, &note)] {
                let out = run(&host, &["remove", "--dry-run", one]);
                let message = format!("1 other record has the same text, and stays: {other}\n");
                assert_contains(&out, &message);
            }
            // A tag of its own points to the deleted record.
            run(&host, &["tag", "--id", &captured, "--add", "b#2"]);

            // The last record of the log is deleted here, and the session is on.
            type_line("echo last plum-words");
            let last = id_of(&host, "command", "echo last");
            let before = records(&host);
            let ids = [&command, &captured, &note, &wrote, &request, &last];
            let mut args = vec!["remove", "--yes"];
            args.extend(ids.iter().map(|id| id.as_str()));
            let out = run(&host, &args);
            assert_contains(
                &out,
                "Deleted 4 commands, 1 output, 1 note and the words of 1 request.",
            );
            assert_contains(&out, "The records of 1 file that the command changed stay");
            assert_contains(&out, "/f. To delete them too");
            assert!(!out.contains(SECRET) && !out.contains("sent"), "{out}");

            let after = records(&host);
            let mark = after.iter().find(|record| record.id.to_string() == request);
            let mark = mark.expect("the mark of the request stays");
            assert_eq!(mark.details, Details::Request(Request { text: None }));
            let others = |records: Vec<Record>| -> Vec<Record> {
                let is_other = |record: &Record| record.id != mark.id;
                records.into_iter().filter(is_other).collect()
            };
            assert_only_these_are_gone(
                others(before),
                others(after.clone()),
                &[&command, &captured, &output, &note, &wrote, &last],
            );
            assert_complete(&host);

            // The file still has its content. Without it, nothing is left.
            let path = host.home.path().canonicalize().unwrap().join("f");
            run(&host, &["remove", "--yes", path.to_str().unwrap()]);
            assert_nowhere(&host, SECRET);
            assert_complete(&host);

            type_line("echo after");
            let number = |id: &str| id.rsplit('-').next().unwrap().parse::<u64>().unwrap();
            let new = id_of(&host, "command", "echo after");
            assert!(number(&new) > number(&last), "{new} {last}");
            let requests = run(&host, &["log", "--requests", "--all"]);
            assert_contains(&requests, " (request)\n");
            for args in [
                &["log", "--all"] as &[&str],
                &["log", "--tag", "a#1", "--all", "--json"],
                &["files"],
                &["status"],
            ] {
                let output = trops(&host, args);
                assert!(output.status.success(), "{args:?}");
                assert!(!text(&output.stderr).contains("could not be read"));
            }
            if is_committed {
                run(&host, &["sync"]);
                assert!(!objects(&remote).contains(SECRET));
                let names = git(&remote, &["ls-tree", "-r", "--name-only", "main"]);
                assert!(!names.contains(&output), "{names}");
            }
        }
    }
}

/// The files that it changed are still there, in every view.
#[test]
fn files_stay_without_their_command() {
    let host = Host::new();
    host.shell("bash", "trops on\necho 1 >f; true plum-words\necho 2 >f");
    let id = id_of(&host, "command", SECRET);
    let changed = id_of(&host, "file", "created");
    run(&host, &["remove", "--yes", &id]);
    assert_nowhere(&host, SECRET);
    assert_complete(&host);
    let log = run(&host, &["log"]);
    assert_contains(&log, "(file)");
    assert_contains(&log, "echo 2 >f");
    assert_contains(&run(&host, &["log", "f", "--diff"]), "+1\n");
    assert_contains(&run(&host, &["show", &changed]), "+1\n");
    assert_contains(&run(&host, &["diff", "f"]), "+2\n");
    assert_contains(&run(&host, &["files"]), "/f\n");
    assert!(!trops(&host, &["show", &id]).status.success());
}

#[test]
fn an_output_can_be_deleted_alone() {
    let host = Host::new();
    host.shell(
        "bash",
        "trops on\ntrops capture -- echo plum-words; trops capture -- echo other\n\
         trops capture -- echo other\necho other >f",
    );
    let output = records(&host)
        .into_iter()
        .find(|record| matches!(record.details, Details::Output(_)))
        .unwrap()
        .id
        .to_string();
    let before = records(&host);
    let out = run(&host, &["remove", "--yes", &output]);
    assert_eq!(out, "Deleted 1 output.\n");
    assert_only_these_are_gone(before, records(&host), &[&output]);
    let repo = Repo::new(host.dir().join("repo"));
    assert!(repo.content(&blob_id(b"plum-words\n")).is_err());
    assert_complete(&host);

    // Several outputs of one line go together. The content stays where another
    // output and a file have the same.
    let command = id_of(&host, "command", "plum-words");
    let second = id_of(&host, "output", &command);
    let before = records(&host);
    let out = run(&host, &["remove", "--yes", &second, &command, &second]);
    assert_contains(&out, "Deleted 1 command and 1 output.");
    assert_only_these_are_gone(before, records(&host), &[&command, &second]);
    assert_nowhere(&host, SECRET);
    assert_complete(&host);
    assert!(repo.content(&blob_id(b"other\n")).is_ok());
}

#[test]
fn what_cannot_be_deleted() {
    let (_place, remote) = shared();
    let (one, two) = (Host::named("host1", &remote), Host::named("host2", &remote));
    one.shell("bash", "trops on\necho one");
    run(&one, &["sync"]);
    two.shell(
        "bash",
        "trops on\necho 1 >f\ntrops note mine\ntrops note mine",
    );
    run(&two, &["sync"]);
    let note = id_of(&two, "note", "mine");
    run(&two, &["tag", "--id", &note, "--add", "a#1"]);
    let of_one = id_of(&one, "command", "echo one");
    let unknown = note.replace('-', "-9");
    let before = snapshot(&two);
    for (id, message) in [
        (id_of(&two, "session", ""), "is the start of a session"),
        (id_of(&two, "tag", "a#1"), "trops tag --id"),
        (id_of(&two, "file", ""), "deleted together: trops remove /"),
        (of_one, "on host1, and can only be deleted there"),
        (unknown, "there is no record"),
    ] {
        // Not even the one that could be.
        for args in [
            &["remove", "--yes", &note, &id, "f"],
            &["remove", "--dry-run", &id, &note, "f"],
        ] {
            let output = trops(&two, args);
            assert!(!output.status.success(), "{id}");
            let error = text(&output.stderr);
            assert_contains(&error, message);
            assert_contains(&error, "nothing was deleted");
            assert_eq!(snapshot(&two), before, "{id}");
        }
    }
    let output = trops(&two, &["remove", "--keep-records", &note]);
    assert_contains(&text(&output.stderr), "only for files");
    assert_eq!(snapshot(&two), before);

    // A number is a file, and so is an ID after `./`.
    let output = trops(&two, &["remove", "3"]);
    assert_contains(&text(&output.stderr), "give its whole ID");
    fs::write(two.home.path().join("zzzzzzzz-1"), "").unwrap();
    let output = trops(&two, &["remove", "--yes", "zzzzzzzz-1"]);
    assert_contains(&text(&output.stderr), "trops remove ./zzzzzzzz-1");
    let out = run(&two, &["remove", "--yes", "./zzzzzzzz-1"]);
    assert_contains(&out, "/zzzzzzzz-1 is not recorded from now on.");

    // A record and a file at once. The other note stays.
    let out = run(&two, &["remove", "--yes", &note, "f"]);
    assert_contains(&out, "Deleted 1 note and 1 record of 1 file.");
    assert_contains(&out, "/f is not recorded from now on.");
    assert_contains(&run(&two, &["log"]), "(note) mine");
    let again = run(&two, &["remove", &note]);
    assert_contains(&again, "Nothing is left of");
}

#[test]
fn it_shows_them_and_asks_first() {
    let host = Host::new();
    host.shell(
        "bash",
        "trops on\ntrops capture -- echo plum-words\ntrops capture -- echo plum-words",
    );
    let id = id_of(&host, "command", SECRET);
    let other = id_of(&host, "command", SECRET);
    let before = snapshot(&host);
    // What does not go to a terminal may be kept by someone else.
    let dry = trops(&host, &["remove", "--dry-run", &id]);
    let refused = trops(&host, &["remove", &id]);
    assert!(dry.status.success() && !refused.status.success());
    for output in [text(&dry.stdout), text(&refused.stderr)] {
        assert_contains(&output, "To delete: 1 command and 1 output\n");
        assert_contains(&output, &format!("{other} (command, "));
        assert_contains(&output, "only shown in a terminal");
        assert_contains(&output, "1 other record has the same text, and stays: ");
        assert!(!output.contains(SECRET), "{output}");
    }
    assert_eq!(snapshot(&host), before);

    let ask = |answer: &str, expected: &str| {
        let mut command = host.command(TROPS);
        command.args(["remove", &id]);
        let mut screen = Screen::new(command);
        let seen = screen.wait_for("cannot be brought back. [y/N] ");
        assert_contains(&seen, "    trops capture -- echo plum-words\r\n");
        assert_contains(&seen, "    plum-words\r\n");
        screen.type_keys(answer);
        screen.wait_for(expected);
        assert!(screen.child.wait().unwrap().success());
    };
    ask("\n", "Nothing was deleted");
    assert_eq!(snapshot(&host), before);
    ask("y\n", "Deleted 1 command and 1 output.");
    // The other one is as it was.
    assert_contains(&run(&host, &["log"]), SECRET);
    assert_complete(&host);
}

#[test]
fn the_other_hosts_lose_them_too() {
    let (_place, remote) = shared();
    let (one, two) = (Host::named("host1", &remote), Host::named("host2", &remote));
    one.shell(
        "bash",
        "trops on\ntrops tag a#1\ntrops capture -- echo plum-words\ntrops note stays",
    );
    ask_claude(&one, "Ask for plum-words");
    two.shell("bash", "trops on\ntrops tag a#1\necho two");
    for host in [&one, &two, &one] {
        run(host, &["sync"]);
    }
    let id = id_of(&one, "command", SECRET);
    let output = id_of(&one, "output", &id);
    let request = id_of(&one, "request", SECRET);
    let shown = ["show", &id, "--output"];
    assert_contains(&run(&two, &shown), SECRET);
    let sent = git(&remote, &["rev-parse", "main"]);
    let (one_before, two_before) = (records(&one), records(&two));

    let out = run(&one, &["remove", "--yes", &id, &request]);
    assert_contains(&out, "Some of this was already sent.");
    assert_contains(&out, "change the password");
    assert_contains(&run(&one, &["status"]), "a deletion to send");
    assert_contains(&run(&one, &["sync"]), "Received: 0 records");
    assert_contains(&run(&one, &["status"]), "nothing to send");
    let out = run(&two, &["sync"]);
    assert_contains(&out, "Received: 0 records");

    // The history goes on, and still has it. The newest state has not.
    git(
        &remote,
        &["merge-base", "--is-ancestor", sent.trim(), "main"],
    );
    assert_contains(&history(&remote, "main"), SECRET);
    let names = git(&remote, &["ls-tree", "-r", "--name-only", "main"]);
    assert!(!names.contains(&output), "{names}");
    for name in names.lines() {
        let content = git(&remote, &["show", &format!("main:{name}")]);
        assert!(!content.contains(SECRET), "{name}");
    }
    assert!(!trops(&two, &shown).status.success());
    let log = run(&two, &["log", "--tag", "a#1", "--all"]);
    assert!(!log.contains(SECRET), "{log}");
    assert_contains(&log, "(note) stays");
    assert_contains(&run(&two, &["log", "--requests", "--all"]), " (request)\n");
    assert_eq!(records(&two), two_before);
    let kept = |records: Vec<Record>| -> Vec<Record> {
        let other = |record: &Record| record.id.to_string() != request;
        records.into_iter().filter(other).collect()
    };
    assert_only_these_are_gone(kept(one_before), kept(records(&one)), &[&id, &output]);
    for host in [&one, &two] {
        assert_complete(host);
    }

    // It does not come back, and does not get into another repository.
    one.shell("bash", "trops on\necho later");
    two.shell("bash", "trops on\necho later");
    for host in [&two, &one, &two] {
        assert!(!run(host, &["sync"]).contains("another machine"));
    }
    assert!(!trops(&two, &shown).status.success());
    let (_other, second) = shared();
    for host in [&one, &two, &one] {
        run(
            host,
            &["setup", "--remote", second.to_str().unwrap(), "--yes"],
        );
        run(host, &["sync"]);
    }
    assert!(!history(&second, "main").contains(SECRET));
    assert_contains(&run(&two, &["log", "--all"]), "(note) stays");
}

/// Nobody knows whether the push has arrived.
#[test]
fn an_unknown_push() {
    for (when, has_arrived) in [("before", false), ("after", true)] {
        let (_place, remote) = shared();
        let host = Host::named("host1", &remote);
        host.shell("bash", "trops on\necho 1 >g");
        run(&host, &["sync"]);
        host.shell("bash", "trops on\ntrops capture -- echo plum-words");
        assert!(Stopper::new().run(&host, &["sync"], "push", 1, when));
        let id = id_of(&host, "command", SECRET);
        assert_contains(&run(&host, &["remove", "--yes", &id]), "already sent");
        run(&host, &["sync"]);
        assert_eq!(history(&remote, "main").contains(SECRET), has_arrived);
        let here = objects(&host.dir().join("repo"));
        assert_eq!(here.contains(SECRET), has_arrived);
        assert_complete(&host);
    }
}

/// Stops it with every call of Git, and finishes it each time.
#[test]
fn it_can_be_stopped_at_any_point() {
    let (_place, remote) = shared();
    let host = Host::named("host1", &remote);
    host.shell("bash", "trops on\ntrops capture -- echo sent-words");
    run(&host, &["sync"]);
    host.shell(
        "bash",
        "trops on\ntrops capture -- echo plum-words\ntrops note stays",
    );
    ask_claude(&host, "Use plum-words");
    run(&host, &["sync", "--dry-run"]);
    let ids = [
        id_of(&host, "command", "sent-words"),
        id_of(&host, "command", SECRET),
        id_of(&host, "request", SECRET),
    ];
    let mut args = vec!["remove", "--yes"];
    args.extend(ids.iter().map(String::as_str));
    let args = &args;
    let expected = {
        let done = copy_of(&host);
        run(&done, args);
        records(&done)
    };
    let stopper = &Stopper::new();
    let is_done = &AtomicBool::new(false);
    let (host, expected, remote) = (&host, &expected, &remote);
    std::thread::scope(|scope| {
        for start in 1..=4 {
            scope.spawn(move || {
                let mut at = start;
                while !is_done.load(Ordering::Relaxed) {
                    let copy = copy_of(host);
                    let own = copy.home.path().join("shared.git");
                    let status = Command::new("cp").arg("-R").args([remote, &own]).status();
                    assert!(status.unwrap().success());
                    let repo = copy.dir().join("repo");
                    let url = own.to_str().unwrap();
                    git(&repo, &["remote", "set-url", "origin", url]);
                    fs::remove_file(copy.dir().join("state/allowed.json")).unwrap();
                    let when = if at % 8 < 4 { "before" } else { "after" };
                    if !stopper.run(&copy, args, "", at, when) {
                        is_done.store(true, Ordering::Relaxed);
                        assert!(at > 15, "only {at} calls");
                        break;
                    }
                    let is_begun = copy.dir().join("state/deleted.json").exists();
                    // Work goes on, and a sync or the same call finishes it.
                    copy.shell("bash", "trops on\necho between");
                    match is_begun && at % 3 == 0 {
                        true => run(&copy, &["setup", "--yes"]),
                        false => run(&copy, args),
                    };
                    run(&copy, &["sync", "--yes"]);
                    let status = trops(&copy, &["status"]);
                    assert!(!text(&status.stderr).contains("was stopped"));
                    let left = records(&copy);
                    for record in expected {
                        assert!(left.contains(record), "{at}: {record:?}");
                    }
                    assert!(!format!("{left:?}").contains("-words"), "{at}");
                    for repo in [&repo, &own] {
                        let all = objects(repo);
                        assert!(!all.contains(SECRET), "{at} {}", repo.display());
                        // This was sent before.
                        assert!(all.contains("sent-words"), "{at}");
                    }
                    assert_complete(&copy);
                    at += 4;
                }
            });
        }
    });
}
