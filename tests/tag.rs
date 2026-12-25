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
        &["tag", "--id", "k7m2q9x4"],
        // Trops is not on.
        &["tag", "a"],
        &["tag"],
    ] {
        let output = host.command(TROPS).args(args).output().unwrap();
        assert!(!output.status.success(), "{args:?}");
    }
}
