//! `trops log --unread` for the session of an AI.

mod common;

use std::fs::{self, OpenOptions};
use std::io::Write;

use common::{Host, TROPS, assert_contains};

/// Writes logs by hand, as if they came from different sessions and hosts.
struct Logs(Host);

impl Logs {
    /// The reader is the session `reader`, with the tag `app#12`.
    fn new() -> Self {
        let logs = Self(Host::new());
        logs.start("reader");
        let tags = logs.0.dir().join("state/tags");
        fs::create_dir_all(&tags).unwrap();
        fs::write(tags.join("reader.json"), r#"["app#12"]"#).unwrap();
        logs
    }

    fn add(&self, id: &str, day: u32, tags: &str, details: &str) {
        let session = id.split('-').next().unwrap();
        let path = self.0.dir().join(format!("live/{session}.jsonl"));
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        writeln!(
            file,
            r#"{{"v":1,"id":"{id}","time":"2026-12-{day:02}T00:00:00Z","actor":{{"type":"human"}},"tags":[{tags}],{details}}}"#
        )
        .unwrap();
    }

    fn start(&self, session: &str) {
        let details =
            r#""kind":"session","host":"host1","workspace":null,"user":"user1","parent":null"#;
        self.add(&format!("{session}-1"), 1, "", details);
    }

    fn command(&self, id: &str, day: u32, tags: &str) {
        let details = r#""kind":"command","cwd":"/","command":"make","exit":0"#;
        self.add(id, day, tags, details);
    }

    fn tag(&self, id: &str, of: &str) {
        let details = format!(r#""kind":"tag","of":"{of}","add":["app#12"]"#);
        self.add(id, 20, "", &details);
    }

    fn run(&self, args: &[&str]) -> (Vec<String>, String) {
        let args = [&["log", "--unread", "--json"], args].concat();
        let mut command = self.0.command(TROPS);
        let output = command.args(args).env("TROPS_SESSION", "reader").output();
        let output = output.unwrap();
        let ids = String::from_utf8(output.stdout).unwrap();
        let ids = ids.lines().map(|line| {
            let line: serde_json::Value = serde_json::from_str(line).unwrap();
            line["id"].as_str().unwrap().to_owned()
        });
        (ids.collect(), String::from_utf8(output.stderr).unwrap())
    }

    #[track_caller]
    fn expect(&self, args: &[&str], ids: &[&str]) {
        assert_eq!(self.run(args).0, ids);
    }
}

const TAG: &str = r#""app#12""#;

#[test]
fn only_what_is_new() {
    let logs = Logs::new();
    logs.start("aaaa");
    logs.command("aaaa-2", 10, TAG);
    logs.command("aaaa-3", 10, "");
    // The own work of the reader is not news.
    logs.command("reader-2", 10, TAG);

    logs.expect(&[], &["aaaa-2"]);
    let (ids, message) = logs.run(&[]);
    assert_eq!((ids.len(), &*message), (0, "Nothing to show.\n"));
    logs.command("aaaa-4", 11, TAG);
    logs.expect(&[], &["aaaa-4"]);

    // Work that arrives late, with an older time.
    logs.start("bbbb");
    logs.command("bbbb-2", 2, TAG);
    logs.expect(&[], &["bbbb-2"]);
    logs.expect(&[], &[]);
}

#[test]
fn work_that_gets_its_tag_later() {
    let logs = Logs::new();
    for session in ["aaaa", "bbbb", "cccc"] {
        logs.start(session);
    }
    logs.command("aaaa-2", 10, "");
    logs.command("aaaa-3", 10, TAG);
    logs.command("bbbb-2", 11, "");
    logs.expect(&[], &["aaaa-3"]);

    // It is before the position in a log that was read already. What was read
    // does not come again, although it gets the same tag once more.
    logs.tag("cccc-2", "aaaa-2");
    logs.tag("cccc-3", "aaaa-3");
    logs.expect(&[], &["aaaa-2"]);
    logs.tag("cccc-4", "bbbb");
    logs.expect(&[], &["bbbb-2"]);
    logs.command("bbbb-3", 12, "");
    logs.expect(&[], &["bbbb-3"]);
    logs.expect(&[], &[]);
}

#[test]
fn a_tag_for_the_work_up_to_now() {
    let logs = Logs::new();
    logs.start("aaaa");
    logs.start("bbbb");
    logs.command("aaaa-2", 10, "");
    logs.command("aaaa-3", 11, "");
    let tag = |id: &str, through: &str| {
        let details = format!(r#""kind":"tag","of":"aaaa","add":["app#12"],"through":"{through}""#);
        logs.add(id, 20, "", &details);
    };
    tag("bbbb-2", "aaaa-2");
    logs.expect(&[], &["aaaa-2"]);

    // What comes next has the tags of its own.
    logs.command("aaaa-4", 21, "");
    logs.expect(&[], &[]);
    logs.command("aaaa-5", 22, TAG);
    logs.expect(&[], &["aaaa-5"]);
    // Only what was not covered before is new.
    tag("bbbb-3", "aaaa-4");
    logs.expect(&[], &["aaaa-3", "aaaa-4"]);
    logs.expect(&[], &[]);
}

#[test]
fn a_list_that_was_cut_short() {
    let logs = Logs::new();
    logs.start("aaaa");
    logs.start("bbbb");
    logs.command("aaaa-2", 10, TAG);
    logs.command("bbbb-2", 11, TAG);
    logs.command("aaaa-3", 12, TAG);
    logs.command("bbbb-3", 13, "");
    logs.tag("bbbb-4", "bbbb-3");

    let (ids, message) = logs.run(&["--limit", "2"]);
    assert_eq!(ids, ["aaaa-2", "bbbb-2"]);
    assert_contains(&message, "2 more rows are unread");
    // Something older arrives before the rest was read.
    logs.start("cccc");
    logs.command("cccc-2", 2, TAG);
    let (ids, message) = logs.run(&["--limit", "2"]);
    assert_eq!(ids, ["cccc-2", "aaaa-3"]);
    assert_contains(&message, "One more row is unread");
    logs.expect(&[], &["bbbb-3"]);
    logs.expect(&[], &[]);
}

#[test]
fn each_tag_has_its_own_position() {
    let logs = Logs::new();
    logs.start("aaaa");
    logs.command("aaaa-2", 10, r#""app#12","other""#);
    logs.command("aaaa-3", 10, r#""other""#);
    logs.expect(&[], &["aaaa-2"]);
    logs.expect(&["--tag", "other"], &["aaaa-2", "aaaa-3"]);
    logs.expect(&["--tag", "other"], &[]);
}

#[test]
fn output_that_is_added_to_a_command_makes_it_new() {
    let logs = Logs::new();
    logs.start("aaaa");
    logs.command("aaaa-2", 10, TAG);
    logs.expect(&[], &["aaaa-2"]);
    let blob = "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391";
    let details = format!(
        r#""kind":"output","of":"aaaa-2","blob":"{blob}","bytes":0,"omitted":0,"masked":0"#
    );
    logs.add("aaaa-3", 11, TAG, &details);
    logs.expect(&[], &["aaaa-2", "aaaa-3"]);
    logs.expect(&[], &[]);
}

#[test]
fn a_tag_is_needed() {
    let logs = Logs::new();
    fs::write(logs.0.dir().join("state/tags/reader.json"), "[]").unwrap();
    assert_contains(&logs.run(&[]).1, "trops log --unread --tag <tag>");
    assert_contains(&logs.run(&["--by", "ai"]).1, "cannot be used with");
}

#[test]
fn a_tag_that_was_removed_and_given_again() {
    let logs = Logs::new();
    logs.start("aaaa");
    logs.start("bbbb");
    logs.command("aaaa-2", 10, TAG);
    logs.command("aaaa-3", 11, TAG);
    let remove = r#""kind":"tag","of":"aaaa-2","add":[],"remove":["app#12"]"#;
    logs.add("bbbb-2", 12, "", remove);
    logs.expect(&[], &["aaaa-3"]);
    logs.expect(&[], &[]);

    // It was not shown so far.
    logs.tag("bbbb-3", "aaaa-2");
    logs.expect(&[], &["aaaa-2"]);
    logs.expect(&[], &[]);
}
