//! `trops log --tag` says which work of AI tools it leaves out.

mod common;

use std::fs;
use std::process::Command;

use common::{Host, TROPS, assert_contains};
use tempfile::TempDir;
use trops::users;

const HUMAN: &str = r#"{"type":"human"}"#;
const AI: &str = r#"{"type":"ai","tool":"some-agent"}"#;

/// Writes one session. Each command has a minute, tags and a command line.
fn session(host: &Host, id: &str, parent: Option<&str>, commands: &[(u32, &str, &str)]) {
    let actor = if id.starts_with("ai") { AI } else { HUMAN };
    let parent = parent.map_or("null".to_owned(), |id| format!("{id:?}"));
    let mut log = format!(
        r#"{{"v":1,"id":"{id}-1","time":"2026-12-01T01:00:00Z","kind":"session","actor":{actor},"tags":[],"host":"host1","workspace":null,"user":"user1","parent":{parent}}}"#
    ) + "\n";
    for (index, (minute, tag, line)) in commands.iter().enumerate() {
        let number = index + 2;
        let tags = if tag.is_empty() {
            "[]".to_owned()
        } else {
            format!("[{tag:?}]")
        };
        log += &format!(
            r#"{{"v":1,"id":"{id}-{number}","time":"2026-12-01T01:{minute:02}:00Z","kind":"command","actor":{actor},"tags":{tags},"cwd":"/","command":"{line}","exit":0,"ms":1}}"#
        );
        log += "\n";
    }
    let live = host.dir().join("live");
    fs::create_dir_all(&live).unwrap();
    fs::write(live.join(format!("{id}.jsonl")), log).unwrap();
}

/// Runs `trops log` in this session, or in none.
fn log_in(host: &Host, current: &str, args: &[&str]) -> (String, String) {
    let mut command = host.command(TROPS);
    command.arg("log").args(args).env("TROPS_SESSION", current);
    let output = command.output().unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (text(output.stdout), text(output.stderr))
}

fn message(host: &Host, args: &[&str]) -> String {
    log_in(host, "", args).1
}

const TAG: [&str; 2] = ["--tag", "app#12"];

fn with_tag(host: &Host, args: &[&str]) -> String {
    message(host, &[&TAG, args].concat())
}

/// A person with tagged work, and an AI that was started before the tag was set.
fn sample() -> Host {
    let host = Host::new();
    session(
        &host,
        "shell1",
        None,
        &[(1, "", "make a"), (10, "app#12", "make b")],
    );
    session(
        &host,
        "ai1",
        Some("shell1"),
        &[(2, "", "make c"), (3, "", "ls"), (20, "", "make d")],
    );
    host
}

const TWO_ROWS: &str = "2 rows without a tag, of an AI session that was started from a shell with app#12, are not shown. To tag that session: trops tag --id ai1 'app#12'\n";

#[test]
fn the_advice_works() {
    let host = sample();
    assert_eq!(
        with_tag(&host, &[]),
        TWO_ROWS,
        "small commands do not count"
    );
    assert_contains(&with_tag(&host, &["--small"]), "3 rows without a tag");

    let tag = |args: &[&str]| {
        let mut command = host.command(TROPS);
        let output = command.arg("tag").args(args).output().unwrap();
        assert!(output.status.success(), "{args:?}");
    };
    // One of the two, and then all.
    tag(&["--id", "ai1-2", "app#12"]);
    assert_contains(&with_tag(&host, &[]), "One row without a tag, of an AI");
    tag(&["--id", "ai1", "app#12"]);
    assert!(!with_tag(&host, &[]).contains("without a tag"));
    // A tag that was taken off again.
    tag(&["--id", "ai1", "--remove", "app#12"]);
    assert_contains(&with_tag(&host, &[]), TWO_ROWS);
}

#[test]
fn the_result_itself_stays_the_same() {
    let host = sample();
    for format in ["--json", "--markdown"] {
        let (out, err) = log_in(&host, "", &[&TAG as &[&str], &[format]].concat());
        assert_contains(&out, "make b");
        assert!(!out.contains("without a tag"), "{out}");
        assert_eq!(err, TWO_ROWS);
    }
}

#[test]
fn unrelated_work_is_not_mentioned() {
    let host = Host::new();
    session(&host, "shell1", None, &[(1, "app#12", "make a")]);
    // Its only record with this tag is no work.
    session(&host, "shell2", None, &[(1, "app#12", "trops tag app#12")]);
    session(&host, "shell3", None, &[(1, "other", "make a")]);
    for (id, parent) in [
        ("ai1", None),
        ("ai2", Some("shell2")),
        ("ai3", Some("shell3")),
        ("ai4", Some("missing")),
        // Not an AI.
        ("shell4", Some("shell1")),
    ] {
        session(&host, id, parent, &[(5, "", "make b")]);
    }
    // Another tag was chosen for this work.
    session(&host, "ai5", Some("shell1"), &[(5, "other", "make b")]);
    assert!(!with_tag(&host, &[]).contains("without a tag"));

    // Started by an AI: what counts is the session that it was started from.
    session(&host, "ai6", Some("shell1"), &[(5, "app#12", "make b")]);
    session(&host, "ai7", Some("ai6"), &[(6, "", "make c")]);
    session(&host, "ai8", Some("ai7"), &[(6, "", "make c")]);
    assert_contains(&with_tag(&host, &[]), "trops tag --id ai7 ");
}

#[test]
fn work_that_another_option_leaves_out_is_not_mentioned() {
    let host = sample();
    for args in [
        &["--by", "human"] as &[&str],
        &["--host", "host2"],
        &["--session", "shell1"],
        &["--since", "2026-12-02"],
    ] {
        let message = with_tag(&host, args);
        assert!(!message.contains("without a tag"), "{args:?}: {message}");
    }
    // The person worked with the tag, even if that is not shown now.
    for args in [&["--by", "ai"] as &[&str], &["--session", "ai1"]] {
        assert_contains(&with_tag(&host, args), TWO_ROWS);
    }
    // Without a tag to look for, nothing is missing.
    for args in [&["--by", "ai"] as &[&str], &["--session", "shell1"]] {
        let message = message(&host, args);
        assert!(!message.contains("without a tag"), "{args:?}: {message}");
    }
}

#[test]
fn what_the_limit_cuts_is_not_mentioned() {
    let host = sample();
    // In order: make c, make b with the tag, make d.
    assert_contains(&with_tag(&host, &["--limit", "3"]), TWO_ROWS);
    for limit in ["1", "2"] {
        assert_contains(
            &with_tag(&host, &["--limit", limit]),
            "One row without a tag",
        );
    }
    session(
        &host,
        "shell1",
        None,
        &[(30, "app#12", "make b"), (31, "app#12", "make e")],
    );
    assert_eq!(
        with_tag(&host, &["--limit", "1"]),
        "One earlier row is not shown, because of --limit.\n"
    );
}

#[test]
fn a_session_with_another_tag_is_not_tagged_as_a_whole() {
    let host = sample();
    session(
        &host,
        "ai1",
        Some("shell1"),
        &[(2, "", "make c"), (20, "app#13", "make d")],
    );
    assert_eq!(
        with_tag(&host, &[]),
        "One row without a tag, of an AI session that was started from a shell with app#12, is not shown. It also has work with another tag, so tag single records: trops tag --id ai1-<NUMBER> 'app#12'\n"
    );
    session(&host, "ai2", Some("shell1"), &[(4, "", "make c")]);
    assert_contains(
        &with_tag(&host, &[]),
        "not shown: ai2, ai1. Some also have work with another tag, so tag single records: trops tag --id <ID>-<NUMBER> 'app#12'\n",
    );
}

#[test]
fn many_sessions_are_one_short_message() {
    let host = sample();
    for minute in 2..=5 {
        let id = format!("ai{minute}");
        session(&host, &id, Some("shell1"), &[(minute, "", "make c")]);
    }
    assert_eq!(
        with_tag(&host, &[]),
        "6 rows without a tag, of 5 AI sessions that were started from a shell with app#12, are not shown: ai1, ai5, ai4 and 2 more. To tag one of them: trops tag --id <ID> 'app#12'\n"
    );
}

#[test]
fn a_session_with_tags_says_it_too() {
    let host = sample();
    let set = |id: &str, tags: &str| {
        let state = host.dir().join("state/tags");
        fs::create_dir_all(&state).unwrap();
        fs::write(state.join(format!("{id}.json")), tags).unwrap();
    };
    set("shell1", r#"["app#12"]"#);
    let (_, err) = log_in(&host, "shell1", &[]);
    assert_contains(&err, "One row of this session without app#12 is not shown.");
    assert_contains(&err, TWO_ROWS);

    set("shell1", r#"["app#12","app#13"]"#);
    let (_, err) = log_in(&host, "shell1", &[]);
    assert_contains(&err, "started from a shell with app#12 or app#13, are");
    assert_contains(&err, "trops tag --id ai1 <TAG>\n");

    // In the session of the AI, its rows are counted only once.
    set("ai1", r#"["app#12"]"#);
    let (_, err) = log_in(&host, "ai1", &[]);
    assert_contains(&err, "2 rows of this session without app#12 are not shown.");
    assert!(!err.contains("without a tag"), "{err}");
    let (_, err) = log_in(&host, "ai1", &TAG);
    assert_eq!(err, TWO_ROWS);
}

/// The usual limit was not chosen by the user, so it hides no message.
#[test]
fn a_long_task_does_not_hide_the_message() {
    let host = sample();
    let commands: Vec<_> = (0..55).map(|_| (30, "app#12", "make b")).collect();
    session(&host, "shell1", None, &commands);
    let state = host.dir().join("state/tags");
    fs::create_dir_all(&state).unwrap();
    fs::write(state.join("shell1.json"), r#"["app#12"]"#).unwrap();
    let (_, err) = log_in(&host, "shell1", &[]);
    assert_contains(&err, "5 earlier rows are not shown.");
    assert_contains(&err, TWO_ROWS);
}

#[test]
fn the_history_of_a_file_counts_only_its_changes() {
    let host = sample();
    let log = host.dir().join("live/ai1.jsonl");
    let mut text = fs::read_to_string(&log).unwrap();
    let folder = host.home.path().canonicalize().unwrap();
    let change = |id: &str, of: &str, tags: &str, name: &str| {
        let path = folder.join(name);
        let state = r#"{"blob":"1","owner":"root","group":"root","mode":"0644"}"#;
        format!(
            r#"{{"v":1,"id":"{id}","time":"2026-12-01T01:20:00Z","kind":"file","actor":{AI},"tags":{tags},"of":"{of}","path":{path:?},"change":"modified","before":{state},"after":{state}}}"#
        ) + "\n"
    };
    text += &change("ai1-5", "ai1-2", "[]", "f");
    text += &change("ai1-6", "ai1-4", "[]", "g");
    // A file belongs to one host and user.
    let config = fs::read_to_string(host.dir().join("config.toml")).unwrap();
    let name = config
        .lines()
        .find_map(|line| line.strip_prefix("host = "))
        .unwrap();
    let user = users::user_name(users::current_id());
    let text = text
        .replace(r#""host":"host1""#, &format!(r#""host":{name}"#))
        .replace(r#""user":"user1""#, &format!(r#""user":{user:?}"#));
    fs::write(&log, text).unwrap();

    let of_file = |args: &[&str]| message(&host, &[&["f"], args].concat());
    assert_contains(&of_file(&TAG), "One row without a tag, of an AI");
    assert_eq!(of_file(&[]), "");
    let both = [&TAG as &[&str], &["--by", "human"]].concat();
    assert!(!of_file(&both).contains("without a tag"));
}

/// Tagging work of another host needs a session here.
#[test]
fn work_of_another_host() {
    let place = TempDir::new().unwrap();
    let remote = place.path().join("shared.git");
    let git = Command::new("git")
        .args(["init", "-q", "--bare"])
        .arg(&remote)
        .status();
    assert!(git.unwrap().success());
    let (one, two) = (Host::named("host1", &remote), Host::named("host2", &remote));
    session(&one, "shell1", None, &[(1, "app#12", "make a")]);
    session(&one, "ai1", Some("shell1"), &[(2, "", "make b")]);
    session(&two, "shell2", None, &[(3, "", "make c")]);
    for host in [&one, &two] {
        let sync = host.command(TROPS).arg("sync").output().unwrap();
        assert!(
            sync.status.success(),
            "{}",
            String::from_utf8_lossy(&sync.stderr)
        );
    }

    let hint = "trops tag --id ai1 'app#12'";
    let first = " (for work of another host, run trops on first)\n";
    assert_contains(&with_tag(&one, &[]), &format!("{hint}\n"));
    assert_contains(&with_tag(&two, &[]), &format!("{hint}{first}"));
    let (_, err) = log_in(&two, "shell2", &TAG);
    assert_contains(&err, &format!("{hint}\n"));

    let mut tag = two.command(TROPS);
    tag.args(["tag", "--id", "ai1", "app#12"]);
    assert!(!tag.output().unwrap().status.success());
    let tagged = tag.env("TROPS_SESSION", "shell2").output().unwrap();
    assert!(tagged.status.success());
    assert_eq!(with_tag(&two, &[]), "");
}
