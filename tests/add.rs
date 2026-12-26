//! Files that are recorded on request.

mod common;

use std::fs;

use common::{Host, Run, SHELLS, TROPS, assert_contains};
use trops::git::Repo;
use trops::record::{Change, Details, FileChange, Skipped};

fn files(host: &Host) -> Vec<FileChange> {
    let mut records: Vec<_> = host.logs().into_iter().flatten().collect();
    records.sort_by_key(|record| (record.time, record.id.number));
    let details = records.into_iter().map(|record| record.details);
    details
        .filter_map(|details| match details {
            Details::File(file) => Some(file),
            _ => None,
        })
        .collect()
}

#[track_caller]
fn changes(run: &Run, host: &Host) -> Vec<Change> {
    assert_eq!(run.err.matches("trops:").count(), 0, "{}", run.err);
    files(host).iter().map(|file| file.change).collect()
}

/// The change is made in a script, so the line does not name the file.
#[test]
fn changes_in_a_script_can_be_added() {
    for shell in SHELLS {
        let host = Host::new();
        fs::write(host.home.path().join("f"), "one").unwrap();
        fs::write(host.home.path().join("change"), "printf two >f").unwrap();
        fs::write(host.home.path().join("remove"), "rm f").unwrap();

        let run = host.shell(
            shell,
            "trops on\ntrops add f\ntrops add ./f\nsh change\ntrops add f\nsh remove\ntrops add f",
        );

        use Change::{Added, Deleted, Modified};
        assert_eq!(changes(&run, &host), [Added, Modified, Deleted], "{shell}");
        assert_contains(&run.out, "/f was recorded.");
        assert_contains(&run.out, "/f has not changed since it was last recorded.");
        assert_contains(&run.out, "/f was recorded as deleted.");
        let files = files(&host);
        assert_eq!(files[0].of, None);
        assert_eq!(files[0].before, None);
        assert_eq!(files[1].before, files[0].after);
        let blob = files[1].after.as_ref().unwrap().blob.as_ref().unwrap();
        let content = Repo::new(host.dir().join("repo")).content(blob);
        assert_eq!(content.unwrap(), b"two");
        assert_eq!(files[2].after, None);
    }
}

#[test]
fn a_reason_is_given_when_the_content_is_left_out() {
    let host = Host::new();
    fs::write(host.home.path().join(".env"), "a").unwrap();
    fs::write(host.home.path().join("large"), "x".repeat(1_000_001)).unwrap();

    let run = host.shell("zsh", "trops on\ntrops add .env large");

    assert_contains(
        &run.out,
        "/.env was recorded without its content, because it is on the list of secret files or holds a private key.",
    );
    assert_contains(
        &run.out,
        "/large was recorded without its content, because it is larger than 1 MB.",
    );
    let skipped: Vec<_> = files(&host)
        .iter()
        .map(|file| file.skipped.clone())
        .collect();
    assert_eq!(skipped, [Some(Skipped::Secret), Some(Skipped::TooLarge)]);
}

#[test]
fn wrong_use_is_explained() {
    let host = Host::new();
    fs::write(host.home.path().join("f"), "a").unwrap();

    let output = host.command(TROPS).args(["add", "f"]).output().unwrap();
    assert!(!output.status.success());
    assert_contains(
        &String::from_utf8_lossy(&output.stderr),
        "Run trops on first",
    );

    let run = host.shell(
        "zsh",
        "trops on\ntrops add missing f trops\necho \"code=$?\"",
    );
    assert_contains(&run.err, "/missing does not exist");
    assert_contains(&run.err, "/trops is not a regular file");
    assert_contains(&run.out, "code=1");
    // The others are still recorded.
    assert_eq!(files(&host).len(), 1);
}

#[test]
fn workspaces_are_kept_apart() {
    let host = Host::new();
    host.setup(&["--workspace", "work"]);
    fs::write(host.home.path().join("f"), "a").unwrap();
    host.shell("zsh", "trops on\ntrops add f");
    host.shell("zsh", "trops on work\ntrops add f");
    assert!(files(&host).iter().all(|file| file.change == Change::Added));
    assert_eq!(files(&host).len(), 2);
}

/// `sudo` removes most variables, also the one with the session.
#[test]
fn the_reason_is_given_when_sudo_hides_the_session() {
    let host = Host::new();
    let message = |line: &str| {
        let mut command = host.command(TROPS);
        command
            .args(["add", "/etc/hosts"])
            .env("SUDO_COMMAND", line);
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        String::from_utf8(output.stderr).unwrap()
    };
    assert_contains(
        &message("/home/user1/.cargo/bin/trops add /etc/hosts"),
        "Run it again without sudo",
    );
    // This shell was started with sudo, and can use trops on.
    assert_contains(&message("/bin/bash"), "Run trops on first");
}
