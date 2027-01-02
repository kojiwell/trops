//! Tags for new and for earlier work.

mod common;

use std::fs;

use common::{Host, SHELLS, TROPS, assert_contains};
use trops::record::{Details, Record};

/// The tags of each command.
fn tags(records: &[Record]) -> Vec<(String, Vec<String>)> {
    records
        .iter()
        .filter_map(|record| match &record.details {
            Details::Command(command) if command.command.starts_with("echo") => {
                Some((command.command.clone(), record.tags.clone()))
            }
            _ => None,
        })
        .collect()
}

fn expected(list: &[(&str, &[&str])]) -> Vec<(String, Vec<String>)> {
    list.iter()
        .map(|(line, tags)| {
            let tags = tags.iter().map(ToString::to_string).collect();
            ((*line).to_owned(), tags)
        })
        .collect()
}

#[test]
fn tags_apply_to_later_records() {
    for shell in SHELLS {
        let host = Host::new();

        let run = host.shell(
            shell,
            "trops on\necho a\ntrops tag 'app#12'\necho b\ntrops tag x y x\ntrops tag\necho c\ntrops tag --clear\necho d",
        );

        let records = host.logs().remove(0);
        assert_eq!(
            tags(&records),
            expected(&[
                ("echo a", &[]),
                ("echo b", &["app#12"]),
                ("echo c", &["x", "y"]),
                ("echo d", &[]),
            ]),
            "{shell}: {}",
            run.err
        );
        assert_contains(&run.out, "Tags: app#12\n");
        assert_contains(&run.out, "Tags: x, y\n");
        assert_contains(&run.out, "No tags are set.");
    }
}

#[test]
fn other_sessions_keep_their_own_tags() {
    let host = Host::new();
    host.shell("zsh", "trops on\ntrops tag 'app#12'\necho a");
    host.shell("zsh", "trops on\necho b");

    let all: Vec<_> = host.logs().iter().flat_map(|log| tags(log)).collect();

    assert!(all.contains(&expected(&[("echo a", &["app#12"])])[0]));
    assert!(all.contains(&expected(&[("echo b", &[])])[0]));
}

#[test]
fn earlier_work_is_tagged_without_changing_it() {
    let host = Host::new();
    host.shell("zsh", "trops on\necho a");
    let id = host.logs()[0][0].id.session.to_string();
    let log = host.dir().join(format!("live/{id}.jsonl"));
    let before = fs::read_to_string(&log).unwrap();
    let tag = |target: &str| {
        let mut command = host.command(TROPS);
        command
            .args(["tag", "app#12", "--id", target])
            .output()
            .unwrap()
    };

    // Without a session, the record goes to the tagged log.
    assert!(tag(&format!("{id}-2")).status.success());
    assert!(tag(&id).status.success());

    let after = fs::read_to_string(&log).unwrap();
    assert!(after.starts_with(&before));
    let targets: Vec<String> = host.logs()[0]
        .iter()
        .filter_map(|record| match &record.details {
            Details::Tag(tag) => Some(format!("{} {}", tag.of, tag.add.join(","))),
            _ => None,
        })
        .collect();
    assert_eq!(targets, [format!("{id}-2 app#12"), format!("{id} app#12")]);
    // It says how far it goes, so that later work can have other tags.
    assert_contains(&after, &format!(r#""through":"{id}-3""#));

    // From another session, the record goes to that session.
    host.shell("zsh", &format!("trops on\ntrops tag 'app#13' --id {id}-2"));
    assert_eq!(fs::read_to_string(&log).unwrap(), after);

    for missing in [format!("{id}-99"), "zzzzzzzz".to_owned()] {
        let output = tag(&missing);
        assert!(!output.status.success());
        assert_contains(
            &String::from_utf8_lossy(&output.stderr),
            "no record or session",
        );
    }
}

#[test]
fn wrong_use_is_refused() {
    let host = Host::new();
    for args in [
        &["tag", "a b"] as &[&str],
        &["tag", "a,b"],
        &["tag", ""],
        &["tag", "--clear", "a"],
        &["tag", "--clear", "--remove", "a"],
        &["tag", "a", "--remove", "b"],
        &["tag", "a", "--add", "b"],
        &["tag", "--clear", "--add", "a"],
        &["tag", "--add", "a,b"],
        &["tag", "--remove", "a,b"],
        &["tag", "--id", "k7m2q9x4"],
        // Trops is not on.
        &["tag", "a"],
        &["tag"],
    ] {
        let output = host.command(TROPS).args(args).output().unwrap();
        assert!(!output.status.success(), "{args:?}");
    }
}

/// One session with commands, and what trops says about it.
struct Session {
    host: Host,
    id: String,
}

impl Session {
    fn new(lines: &str) -> Self {
        let host = Host::new();
        host.shell("zsh", lines);
        let id = host.logs()[0][0].id.session.to_string();
        Self { host, id }
    }

    /// Also runs commands that need trops to be on.
    fn trops(&self, args: &[&str]) -> (bool, String) {
        let mut command = self.host.command(TROPS);
        let output = command.args(args).env("TROPS_SESSION", &self.id).output();
        let output = output.unwrap();
        let text = [output.stdout, output.stderr].concat();
        (output.status.success(), String::from_utf8(text).unwrap())
    }

    #[track_caller]
    fn works(&self, args: &[&str]) -> String {
        let (is_ok, text) = self.trops(args);
        assert!(is_ok, "{args:?}: {text}");
        text
    }

    #[track_caller]
    fn fails(&self, args: &[&str]) -> String {
        let (is_ok, text) = self.trops(args);
        assert!(!is_ok, "{args:?}: {text}");
        text
    }

    /// Records one more command.
    fn record(&self, line: &str) {
        self.works(&["record-command", "--exit", "0", "--", line]);
    }

    /// The commands that are found by this tag.
    fn found(&self, tag: &str) -> Vec<String> {
        let json = self.works(&["log", "--all", "--json", "--tag", tag]);
        let lines = json.lines().filter(|line| line.starts_with('{'));
        lines
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .filter_map(|record| Some(record["command"].as_str()?.to_owned()))
            .filter(|command| command.starts_with("echo"))
            .collect()
    }

    /// Writes a line as an older version, or another host, would.
    fn add_line(&self, line: &str) {
        let log = self.host.dir().join(format!("live/{}.jsonl", self.id));
        let text = fs::read_to_string(&log).unwrap();
        fs::write(&log, text + line + "\n").unwrap();
    }
}

#[test]
fn one_of_the_tags_that_are_set_can_be_removed() {
    for shell in SHELLS {
        let host = Host::new();
        let run = host.shell(
            shell,
            "trops on\ntrops tag x y z\ntrops tag --remove y\necho a\ntrops tag --remove y\ntrops tag --remove x --remove z\necho b",
        );
        let expected = expected(&[("echo a", &["x", "z"]), ("echo b", &[])]);
        assert_eq!(tags(&host.logs()[0]), expected, "{shell}: {}", run.err);
        assert_contains(&run.out, "Tags: x, z\n");
        assert_contains(&run.err, "y is not set");
    }
}

#[test]
fn a_tag_can_be_added_to_those_that_are_set() {
    for shell in SHELLS {
        let host = Host::new();
        let run = host.shell(
            shell,
            "trops on\ntrops tag --add x\necho a\ntrops tag --add y --add x --add z\necho b\n\
             trops tag --add v --remove y\necho c\ntrops tag --add w --remove y\n\
             trops tag --add w --remove w\necho d\ntrops tag w\necho e",
        );
        let expected = expected(&[
            ("echo a", &["x"]),
            ("echo b", &["x", "y", "z"]),
            ("echo c", &["x", "z", "v"]),
            // Both were refused, and so changed nothing.
            ("echo d", &["x", "z", "v"]),
            ("echo e", &["w"]),
        ]);
        assert_eq!(tags(&host.logs()[0]), expected, "{shell}: {}", run.err);
        assert_contains(&run.out, "Tags: x, z, v\n");
        assert_contains(&run.err, "y is not set");
        assert_contains(&run.err, "w cannot be added and removed at once");
    }
}

#[test]
fn a_tag_of_earlier_work_is_replaced_by_another_one() {
    let session = Session::new("trops on\ntrops tag x\necho a\ntrops tag x k\necho b");
    let id = session.id.as_str();

    let out = session.works(&["tag", "--id", id, "--add", "y", "--remove", "x"]);
    let of = format!("session {id} (human, ");
    assert_contains(&out, &format!("Removed x from {of}"));
    assert_contains(&out, &format!("Tagged {of}"));
    assert_eq!(session.found("x"), [""; 0]);
    assert_eq!(session.found("y"), ["echo a", "echo b"]);
    assert_eq!(session.found("k"), ["echo b"]);
    // Also what is set there, for what comes next.
    assert_eq!(session.works(&["tag"]), "Tags: k, y\n");
    let logs = session.host.logs();
    let changes = logs[0]
        .iter()
        .filter(|record| matches!(record.details, Details::Tag(_)));
    assert_eq!(changes.count(), 1);

    let err = session.fails(&["tag", "--id", id, "--add", "z", "--remove", "x"]);
    assert_contains(&err, "does not have the tag x");
    let err = session.fails(&["tag", "--id", id, "--add", "z", "--remove", "z"]);
    assert_contains(&err, "z cannot be added and removed at once");
    assert_eq!(session.found("z"), [""; 0]);

    // The same as without the option.
    session.works(&["tag", "--id", id, "--add", "z"]);
    assert_eq!(session.found("z"), ["echo a", "echo b"]);
    assert_eq!(session.found("y"), ["echo a", "echo b"]);
}

#[test]
fn a_wrong_tag_of_one_record_is_removed() {
    let session = Session::new("trops on\ntrops tag x\necho a\necho b");
    let ids: Vec<String> = session.host.logs()[0]
        .iter()
        .filter(|record| {
            matches!(&record.details, Details::Command(command) if command.command.starts_with("echo"))
        })
        .map(|record| record.id.to_string())
        .collect();

    // One that was set when the work was done.
    let out = session.works(&["tag", "--id", &ids[0], "--remove", "x"]);
    assert_eq!(out, format!("Removed x from record {}.\n", ids[0]));
    assert_eq!(session.found("x"), ["echo b"]);

    // One that was given later, to the record or to its session.
    session.works(&["tag", "--id", &ids[1], "y"]);
    session.works(&["tag", "--id", &session.id, "y"]);
    session.works(&["tag", "--id", &ids[1], "--remove", "y"]);
    assert_eq!(session.found("y"), ["echo a"]);

    // It can be given again.
    session.works(&["tag", "--id", &ids[0], "x"]);
    assert_eq!(session.found("x"), ["echo a", "echo b"]);
    session.works(&["tag", "--id", &ids[0], "--clear"]);
    assert_eq!(session.found("x"), ["echo b"]);
    assert_eq!(session.found("y"), [""; 0]);

    let err = session.fails(&["tag", "--id", &ids[0], "--remove", "x"]);
    assert_contains(&err, &format!("{} does not have the tag x", ids[0]));
    let err = session.fails(&["tag", "--id", &ids[0], "--clear"]);
    assert_contains(&err, &format!("{} has no tags", ids[0]));
}

#[test]
fn a_wrong_tag_of_a_session_is_removed() {
    let session = Session::new("trops on\ntrops tag x\necho a\necho b");
    let log = session
        .host
        .dir()
        .join(format!("live/{}.jsonl", session.id));
    session.works(&["tag", "--id", &session.id, "wrong"]);
    session.record("echo c");
    assert_eq!(session.found("wrong"), ["echo a", "echo b", "echo c"]);
    assert_contains(&session.works(&["tag"]), "Tags: x, wrong\n");
    let before = fs::read_to_string(&log).unwrap();

    let out = session.works(&["tag", "--id", &session.id, "--remove", "wrong"]);
    assert_contains(
        &out,
        &format!("Removed wrong from session {} (human, ", session.id),
    );

    // Also from what is set, and nothing that was written has changed.
    assert_eq!(session.found("wrong"), [""; 0]);
    assert_eq!(session.found("x"), ["echo a", "echo b", "echo c"]);
    assert_contains(&session.works(&["tag"]), "Tags: x\n");
    assert!(fs::read_to_string(&log).unwrap().starts_with(&before));

    // What is set later counts for later work, and does not bring it back.
    session.works(&["tag", "wrong"]);
    session.record("echo d");
    assert_eq!(session.found("wrong"), ["echo d"]);

    session.works(&["tag", "--id", &session.id, "--clear"]);
    for tag in ["x", "wrong"] {
        assert_eq!(session.found(tag), [""; 0]);
    }
    assert_contains(&session.works(&["tag"]), "No tags are set.");
}

/// Such a tag was written by 1.0.0-alpha.1, and still is by another host.
#[test]
fn a_tag_for_the_whole_session_can_be_ended() {
    let session = Session::new("trops on\necho a");
    let id = &session.id;
    session.add_line(&format!(
        r#"{{"v":1,"id":"{id}-90","time":"2026-12-24T01:05:00Z","kind":"tag","actor":{{"type":"human"}},"tags":[],"of":"{id}","add":["old"]}}"#
    ));
    session.record("echo b");
    assert_eq!(session.found("old"), ["echo a", "echo b"]);

    let hint = format!("trops tag --id {id} --remove 'old'");
    for args in [&["tag"] as &[&str], &["tag", "new"]] {
        assert_contains(&session.works(args), &hint);
    }

    session.works(&["tag", "--id", id, "--remove", "old"]);
    session.record("echo c");
    assert_eq!(session.found("old"), [""; 0]);
    assert_eq!(session.found("new"), ["echo c"]);
    assert_eq!(session.works(&["tag"]), "Tags: new\n");
}

#[test]
fn several_records_are_tagged_at_once() {
    let session = Session::new("trops on\necho a\necho b\necho c\necho d\necho e");
    let other = session.host.shell(
        "zsh",
        "trops on\necho x\necho y\nprintf '%s\\n' $TROPS_SESSION",
    );
    let other = other.out.lines().last().unwrap().to_owned();
    let id = session.id.as_str();
    session.works(&["tag", "--id", &format!("{id}-4"), "new"]);

    // `echo b` to `echo d`, of which one has the tag.
    let range = format!("{id}-[3-5]");
    let single = format!("{other}-2");
    let out = session.works(&["tag", "--id", &range, "--id", &single, "new"]);

    assert_eq!(out, "Tagged 3 records with new. 1 other had it already.\n");
    assert_eq!(session.found("new").len(), 4);
    for line in ["echo b", "echo c", "echo d", "echo x"] {
        assert!(session.found("new").contains(&line.to_owned()), "{line}");
    }
    // One for each record, which older versions can read too.
    let added = || {
        let logs = session.host.logs();
        let records = logs.iter().flatten();
        records
            .filter(|record| matches!(record.details, Details::Tag(_)))
            .count()
    };
    assert_eq!(added(), 4);

    let out = session.works(&["tag", "--id", &range, "new"]);
    assert_eq!(out, "All 3 records have new already.\n");
    assert_eq!(added(), 4);

    // What is named twice is tagged once.
    let out = session.works(&["tag", "--id", &format!("{id}-[2,2-2],{id}-2"), "twice"]);
    assert_eq!(out, format!("Tagged record {id}-2 with twice.\n"));

    let out = session.works(&["tag", "--id", &format!("{id}-2,{other}"), "both"]);
    assert_contains(
        &out,
        &format!("Tagged record {id}-2 and session {other} (human, "),
    );
}

#[test]
fn tags_of_several_records_are_removed_at_once() {
    let session =
        Session::new("trops on\necho a\ntrops tag x\necho b\ntrops tag x y\necho c\necho d");
    let id = session.id.as_str();
    let ids: Vec<u64> = session.host.logs()[0]
        .iter()
        .filter(|record| matches!(&record.details, Details::Command(command) if command.command.starts_with("echo")))
        .map(|record| record.id.number)
        .collect();
    let range = |first: usize, last: usize| format!("{id}-[{}-{}]", ids[first], ids[last]);

    let out = session.works(&["tag", "--id", &range(0, 2), "--remove", "x", "--add", "z"]);
    assert_contains(&out, "Removed x from ");
    assert_eq!(session.found("x"), ["echo d"]);
    assert_eq!(session.found("z"), ["echo a", "echo b", "echo c"]);
    // It can be given again.
    session.works(&["tag", "--id", &range(0, 1), "x"]);
    assert_eq!(session.found("x"), ["echo a", "echo b", "echo d"]);

    session.works(&["tag", "--id", &range(1, 3), "--clear"]);
    assert_eq!(session.found("x"), ["echo a"]);
    assert_eq!(session.found("y"), [""; 0]);

    // Those without the tag are not mentioned.
    session.works(&["tag", "--id", &format!("{id}-{}", ids[1]), "w"]);
    for change in [&["--remove", "w"] as &[&str], &["--clear"]] {
        session.works(&["tag", "--id", &format!("{id}-{}", ids[1]), "w"]);
        let out = session.works(&[&["tag", "--id", &range(1, 3)], change].concat());
        assert_eq!(out, format!("Removed w from record {id}-{}.\n", ids[1]));
    }

    let err = session.fails(&["tag", "--id", &range(1, 3), "--clear"]);
    assert_contains(
        &err,
        &format!("none of the records {} has tags", range(1, 3)),
    );
    let err = session.fails(&["tag", "--id", &range(0, 3), "--remove", "y"]);
    assert_contains(&err, "has the tag y");
}

#[test]
fn nothing_is_tagged_if_one_part_is_wrong() {
    let session = Session::new("trops on\necho a\necho b\necho c");
    let id = session.id.as_str();
    let log = session.host.dir().join(format!("live/{id}.jsonl"));
    let before = fs::read_to_string(&log).unwrap();

    for (wrong, message) in [
        (format!("{id}-99"), format!("no record or session {id}-99")),
        (
            format!("{id}-[2-99]"),
            format!("no record or session {id}-99"),
        ),
        (
            "zzzz-[2-3]".to_owned(),
            "no record or session zzzz-2".to_owned(),
        ),
        (format!("{id}-[3-2]"), "ends before it begins".to_owned()),
        (format!("{id}-2-3"), "not a valid range".to_owned()),
        (format!("{id}-[1-1]"), "no work of its own".to_owned()),
    ] {
        for parts in [
            [format!("{id}-2"), wrong.clone()],
            [wrong.clone(), id.to_owned()],
        ] {
            let err = session.fails(&["tag", "--id", &parts[0], "--id", &parts[1], "new"]);
            assert_contains(&err, &message);
        }
    }
    // Only one of the two has the tag.
    session.works(&["tag", "--id", &format!("{id}-2"), "x"]);
    let after = fs::read_to_string(&log).unwrap();
    session.fails(&["tag", "--id", &format!("{id}-2,{id}-3"), "--remove", "x"]);

    assert!(after.starts_with(&before));
    assert_eq!(fs::read_to_string(&log).unwrap(), after);
    assert_contains(&session.works(&["tag"]), "No tags are set.");
}

/// Some numbers can be missing, and a range can begin with the session itself.
#[test]
fn a_range_covers_the_work_that_is_there() {
    let session = Session::new("trops on\necho a\necho b");
    let id = session.id.as_str();
    session.add_line(&format!(
        r#"{{"v":1,"id":"{id}-90","time":"2026-12-24T01:05:00Z","kind":"note","actor":{{"type":"human"}},"tags":[],"text":"Done"}}"#
    ));

    let out = session.works(&["tag", "--id", &format!("{id}-[1-90]"), "new"]);

    assert_contains(&out, "records with new.");
    assert_eq!(session.found("new"), ["echo a", "echo b"]);
    let targets: Vec<String> = session.host.logs()[0]
        .iter()
        .filter_map(|record| match &record.details {
            Details::Tag(tag) => Some(tag.of.to_string()),
            _ => None,
        })
        .collect();
    assert!(targets.contains(&format!("{id}-90")));
    assert!(!targets.contains(&format!("{id}-1")));
}
