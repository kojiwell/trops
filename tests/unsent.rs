//! `trops log --unsent` shows what the next sync sends, and `trops setup --sync`
//! decides who starts that sync.

mod common;

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::time::Duration;

use common::repo::{git, history, run, shared, text, trops};
use common::{Host, assert_contains};
use trops::config::Config;
use trops::record::{Details, Record};

/// What `--unsent` prints: the IDs in the list, and the lines below it.
fn listed(host: &Host, more: &[&str]) -> (BTreeSet<String>, String) {
    let args = [&["log", "--unsent", "--json"], more].concat();
    let output = trops(host, &args);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let rows = text(&output.stdout);
    let ids = rows.lines().map(|line| {
        let row: serde_json::Value = serde_json::from_str(line).unwrap();
        row["id"].as_str().unwrap().to_owned()
    });
    (ids.collect(), text(&output.stderr))
}

/// Every record in the logs of this branch.
fn arrived(shared: &Path, branch: &str) -> Vec<Record> {
    if git(shared, &["branch", "--list", branch]).is_empty() {
        return Vec::new();
    }
    let files = git(shared, &["ls-tree", "-r", "--name-only", branch]);
    let logs = files.lines().filter(|path| path.contains("/logs/"));
    let logs = logs.map(|path| git(shared, &["show", &format!("{branch}:{path}")]));
    let logs: String = logs.collect();
    let lines = logs.lines().filter(|line| !line.trim().is_empty());
    lines.map(|l| serde_json::from_str(l).unwrap()).collect()
}

fn has_row(record: &Record) -> bool {
    match &record.details {
        Details::Session(_) | Details::Tag(_) => false,
        Details::Request(request) => request.text.is_some(),
        _ => true,
    }
}

/// The list, `trops status`, `trops sync --dry-run` and what arrives are the
/// same. Returns the list.
#[track_caller]
fn assert_sends_what_is_listed(host: &Host, shared: &Path, branch: &str) -> BTreeSet<String> {
    let before: BTreeSet<String> = arrived(shared, branch)
        .iter()
        .map(|record| record.id.to_string())
        .collect();
    let (ids, about) = listed(host, &[]);
    let status = run(host, &["status"]);
    let dry_run = run(host, &["sync", "--dry-run"]);
    // To look does not change what is listed.
    assert_eq!(listed(host, &[]).0, ids);
    run(host, &["sync", "--yes"]);

    let new = arrived(shared, branch).into_iter();
    let new: Vec<Record> = new
        .filter(|record| !before.contains(&record.id.to_string()))
        .collect();
    let with_row = new.iter().filter(|record| has_row(record));
    let with_row: BTreeSet<String> = with_row.map(|record| record.id.to_string()).collect();
    assert_eq!(ids, with_row);
    let count = new.len();
    match count {
        0 => assert_contains(&about, "All records were sent."),
        count => {
            assert_contains(&about, &format!("{count} records wait to be sent."));
            assert_contains(&status, &format!(", {count} records to send\n"));
            assert_contains(&dry_run, &format!(": {count} records, and "));
        }
    }
    let (left, about) = listed(host, &[]);
    assert!(left.is_empty(), "{left:?}");
    assert_eq!(about, "All records were sent.\n");
    ids
}

fn work(host: &Host, lines: &str) {
    let run = host.shell("bash", &format!("trops on\n{lines}"));
    assert!(!run.err.contains("trops:"), "{}", run.err);
}

fn id_of(host: &Host, line: &str) -> String {
    let records = host.logs().into_iter().flatten();
    let mut found = records.filter(
        |record| matches!(&record.details, Details::Command(command) if command.command == line),
    );
    found.next().expect(line).id.to_string()
}

#[test]
fn the_list_is_what_the_next_sync_sends() {
    let (_place, shared) = shared();
    let one = Host::named("host1", &shared);
    // Nothing was sent before. There is a small command, and two sessions.
    work(
        &one,
        "cd .\necho 1 > a\ntrops capture -- echo kept-words\ntrops note hello\ntrops tag x#1",
    );
    work(&one, "echo 2 > a");
    let ids = assert_sends_what_is_listed(&one, &shared, "main");
    assert!(ids.contains(&id_of(&one, "cd .")));

    // Nothing new, and then only what is new.
    assert!(assert_sends_what_is_listed(&one, &shared, "main").is_empty());
    work(&one, "echo 3 > b");
    let ids = assert_sends_what_is_listed(&one, &shared, "main");
    assert!(!ids.contains(&id_of(&one, "echo 1 > a")));

    // A second workspace on this host.
    run(&one, &["setup", "--workspace", "lab"]);
    one.shell("bash", "trops on lab\necho lab > c");
    work(&one, "echo host > d");
    let ids = assert_sends_what_is_listed(&one, &shared, "main");
    assert!(ids.contains(&id_of(&one, "echo lab > c")));
    assert!(ids.contains(&id_of(&one, "echo host > d")));

    // The records of another host are not in the list.
    let two = Host::named("host2", &shared);
    work(&two, "echo two > f");
    run(&two, &["sync"]);
    run(&one, &["sync"]);
    work(&one, "echo 4 > b");
    let ids = assert_sends_what_is_listed(&one, &shared, "main");
    assert!(!ids.contains(&id_of(&two, "echo two > f")));
}

#[test]
fn after_a_push_that_failed_the_list_is_the_same() {
    let (place, shared) = shared();
    let one = Host::named("host1", &shared);
    work(&one, "echo 1 > a");
    run(&one, &["sync"]);
    work(&one, "echo 2 > a");
    let (before, _) = listed(&one, &[]);

    // The records are committed by the sync, and then nobody answers.
    let away = place.path().join("away.git");
    fs::rename(&shared, &away).unwrap();
    assert!(!trops(&one, &["sync"]).status.success());
    assert_eq!(listed(&one, &[]).0, before);
    fs::rename(&away, &shared).unwrap();

    // Here, the other side refuses the push.
    use std::os::unix::fs::PermissionsExt;
    let hook = shared.join("hooks/pre-receive");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!trops(&one, &["sync"]).status.success());
    assert_eq!(listed(&one, &[]).0, before);
    fs::remove_file(&hook).unwrap();

    work(&one, "echo 3 > a");
    let ids = assert_sends_what_is_listed(&one, &shared, "main");
    assert!(before.is_subset(&ids) && before.len() < ids.len());
}

#[test]
fn after_a_change_of_the_branch_or_repository_everything_is_listed() {
    let (_place, first) = shared();
    let (_other, second) = shared();
    let one = Host::named("host1", &first);
    let two = Host::named("host2", &first);
    work(&two, "echo two > f");
    run(&two, &["sync"]);
    work(&one, "echo 1 > a");
    run(&one, &["sync"]);

    run(&one, &["setup", "--branch", "other"]);
    let ids = assert_sends_what_is_listed(&one, &first, "other");
    assert!(ids.contains(&id_of(&one, "echo 1 > a")));
    assert!(!ids.contains(&id_of(&two, "echo two > f")));

    // The records of other hosts that are here are sent to another repository
    // too.
    run(&one, &["setup", "--branch", "main"]);
    run(&one, &["sync"]);
    run(&one, &["setup", "--remote", second.to_str().unwrap()]);
    let ids = assert_sends_what_is_listed(&one, &second, "main");
    assert!(ids.contains(&id_of(&one, "echo 1 > a")));
    assert!(ids.contains(&id_of(&two, "echo two > f")));
}

#[test]
fn what_is_deleted_is_not_in_the_list() {
    let (_place, shared) = shared();
    let one = Host::named("host1", &shared);
    work(&one, "echo 1 > a");
    run(&one, &["sync"]);
    work(
        &one,
        "echo secret1\ntrops capture -- echo secret2\necho 2 > a",
    );
    for line in ["echo secret1", "trops capture -- echo secret2"] {
        let id = id_of(&one, line);
        assert!(listed(&one, &[]).0.contains(&id));
        run(&one, &["remove", "--yes", &id]);
        assert!(!listed(&one, &[]).0.contains(&id));
    }
    assert_sends_what_is_listed(&one, &shared, "main");
    assert!(!history(&shared, "main").contains("secret"));

    // Of one that was sent, only the deletion is left to send.
    run(&one, &["remove", "--yes", &id_of(&one, "echo 1 > a")]);
    let (ids, about) = listed(&one, &[]);
    assert!(ids.is_empty(), "{ids:?}");
    assert_eq!(
        about,
        "All records were sent. Only a deletion is left to send.\n"
    );
}

#[test]
fn the_lines_below_the_list() {
    let (_place, shared) = shared();
    let alone = Host::new();
    let output = trops(&alone, &["log", "--unsent"]);
    assert!(!output.status.success());
    assert_contains(&text(&output.stderr), "there is no shared repository");

    let one = Host::named("host1", &shared);
    run(&one, &["setup", "--branch", "other"]);
    work(
        &one,
        "ls\ntrops capture -- echo kept-words\ntrops tag x#1\necho 1 > a",
    );
    run(&one, &["tag", "--id", &id_of(&one, "ls"), "y#2"]);
    let about = |args: &[&str]| listed(&one, args).1;
    let all = about(&[]);
    assert_contains(
        &all,
        "Not in this list: the start of 1 session and 1 change of tags.\n",
    );
    let id = id_of(&one, "trops capture -- echo kept-words");
    assert_contains(
        &all,
        &format!("The kept output of these is sent too: {id}."),
    );
    assert_contains(&run(&one, &["show", &id, "--output"]), "kept-words");
    assert_contains(&all, "Nothing is sent before you allow it.");
    run(&one, &["setup", "--yes"]);
    assert_contains(&about(&[]), "trops sync sends this.\n");

    // A part of it says so, and has the same number.
    let (ids, about) = listed(&one, &["--tag", "x#1"]);
    assert!(!ids.contains(&id_of(&one, "ls")));
    assert_contains(&about, "This is only a part. In all, ");
    let (ids, about) = listed(&one, &["--limit", "1"]);
    assert!(ids.contains(&id_of(&one, "echo 1 > a")), "{ids:?}");
    assert_contains(&about, "because of --limit.");

    for other in [
        &["--host", "host1"] as &[&str],
        &["--unread"],
        &["--requests"],
        &["--ssh"],
        &["a"],
    ] {
        let output = trops(&one, &[&["log", "--unsent"], other].concat());
        assert_eq!(output.status.code(), Some(2), "{other:?}");
        assert_contains(&text(&output.stderr), "cannot be used with");
    }
}

/// Whoever looks at the records may want to delete one of them.
#[test]
fn to_look_does_not_send_anything() {
    let (_place, shared) = shared();
    let one = Host::named("host1", &shared);
    work(&one, "echo 1 > a");
    run(&one, &["setup", "--sync", "automatic"]);
    let (ids, about) = listed(&one, &[]);
    assert!(!ids.is_empty());
    assert_contains(&about, "New records are sent by themselves.");
    std::thread::sleep(Duration::from_millis(1500));
    assert!(!one.dir().join("state/sync.json").exists());
    assert_eq!(listed(&one, &[]).0, ids);
}

/// With a manual sync, nothing leaves and nothing comes in by itself.
#[test]
fn a_manual_sync_waits_for_the_user() {
    let (_place, shared) = shared();
    let one = Host::named("host1", &shared);
    let two = Host::named("host2", &shared);
    work(&two, "echo two > f");
    run(&two, &["sync"]);
    let config = one.dir().join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(&config, text.replace("# seconds = 300", "seconds = 0")).unwrap();

    run(&one, &["setup", "--sync", "automatic"]);
    assert_contains(&run(&one, &["status"]), "Sync:      automatic, ");
    let out = run(&one, &["setup", "--sync", "manual"]);
    assert_contains(&out, "The sync is manual now.");
    assert_contains(&out, "trops log --unsent");
    assert_contains(&run(&one, &["status"]), "Sync:      manual, ");
    work(&one, "echo 1 > a\ntrops log");
    let log = run(&one, &["log", "--all", "--since", "1d"]);
    std::thread::sleep(Duration::from_millis(1500));
    assert!(!log.contains("echo two > f"), "{log}");
    assert!(!history(&shared, "main").contains("echo 1 > a"));
    assert!(!one.dir().join("state/sync.json").exists());

    // By hand, without a question. Then it also has the other host.
    run(&one, &["sync"]);
    assert!(history(&shared, "main").contains("echo 1 > a"));
    let log = run(&one, &["log", "--all", "--since", "1d"]);
    assert_contains(&log, "echo two > f");

    run(&one, &["setup", "--sync", "automatic"]);
    work(&one, "echo by-itself > a");
    for _ in 0..600 {
        if history(&shared, "main").contains("by-itself") {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("it was not sent");
}

#[test]
fn the_setting_is_changed_and_the_rest_of_the_file_stays() {
    let (_place, shared) = shared();
    let one = Host::named("host1", &shared);
    let path = one.dir().join("config.toml");
    let read = || fs::read_to_string(&path).unwrap();
    let new = Config::new_file(&"host1".parse().unwrap());
    run(&one, &["setup", "--sync", "automatic"]);
    assert_eq!(read(), new);
    run(&one, &["setup", "--sync", "manual"]);
    assert_eq!(read(), new.replace("automatic = true", "automatic = false"));
    assert!(!path.with_extension("toml.new").exists());

    // As an old version left it, without this part.
    let old = "host = \"host1\"\n\n# mine\n[secret_files]\nallow = []\n";
    fs::write(&path, old).unwrap();
    assert_contains(&run(&one, &["status"]), "Sync:      automatic, ");
    run(&one, &["setup", "--sync", "manual"]);
    assert!(read().starts_with(old), "{}", read());
    assert_contains(&run(&one, &["status"]), "Sync:      manual, ");

    // One that is a link stays a link.
    let real = one.home.path().join("real.toml");
    fs::rename(&path, &real).unwrap();
    std::os::unix::fs::symlink(&real, &path).unwrap();
    run(&one, &["setup", "--sync", "automatic"]);
    assert!(path.is_symlink());
    assert_contains(&fs::read_to_string(&real).unwrap(), "automatic = true\n");

    // Valid, but trops does not try to change it.
    let odd = "host = \"host1\"\nsync = { automatic = true }\n";
    fs::write(&real, odd).unwrap();
    let output = trops(&one, &["setup", "--sync", "manual"]);
    assert!(!output.status.success());
    assert_contains(
        &text(&output.stderr),
        "Write automatic = false there yourself",
    );
    assert_eq!(fs::read_to_string(&real).unwrap(), odd);

    // Together with a new setup, and without a shared repository.
    let alone = Host::new();
    let out = run(&alone, &["setup", "--sync", "manual"]);
    assert_contains(&out, "There is no shared repository yet");
    let out = run(&alone, &["setup", "--remote", shared.to_str().unwrap()]);
    assert_contains(&out, "  Sync:      manual\n");
}
