//! Nothing leaves this host before a person has seen what it is.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use common::{Host, Screen, TROPS, assert_contains};
use tempfile::TempDir;
use trops::config::Config;

const REFUSED: &str = "nothing was sent, because there is no terminal to ask in";

struct Shared(TempDir);

impl Shared {
    fn new() -> Self {
        let place = TempDir::new().unwrap();
        let args = ["init", "-q", "--bare", "-b", "main", "shared.git"];
        git(place.path(), &args);
        Self(place)
    }

    fn path(&self) -> PathBuf {
        self.0.path().join("shared.git")
    }

    fn address(&self) -> String {
        self.path().to_str().unwrap().to_owned()
    }

    /// Of all branches.
    fn commits(&self) -> usize {
        let commits = git(&self.path(), &["rev-list", "--all"]);
        commits.lines().count()
    }

    fn has(&self, branch: &str, text: &str) -> bool {
        let list = ["for-each-ref", "--format=%(refname:short)"];
        let branches = git(&self.path(), &list);
        branches.lines().any(|name| name == branch)
            && git(&self.path(), &["log", "-p", branch]).contains(text)
    }
}

fn git(place: &Path, args: &[&str]) -> String {
    let output = Command::new("git").arg("-C").arg(place).args(args).output();
    let output = output.unwrap();
    assert!(output.status.success(), "{args:?}: {}", err(&output));
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn err(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Without a terminal, as in a script.
fn trops(host: &Host, args: &[&str]) -> Output {
    host.command(TROPS).args(args).output().unwrap()
}

#[track_caller]
fn run(host: &Host, args: &[&str]) -> String {
    let output = trops(host, args);
    assert!(output.status.success(), "{args:?}: {}", err(&output));
    String::from_utf8(output.stdout).unwrap()
}

/// Returns the list that is printed all the same.
#[track_caller]
fn not_allowed(host: &Host) -> String {
    let output = trops(host, &["sync"]);
    assert!(!output.status.success());
    assert_contains(&err(&output), REFUSED);
    assert_contains(&err(&output), "trops sync --yes");
    String::from_utf8(output.stdout).unwrap()
}

/// Set up, but nothing was allowed. It only syncs when the test says so.
fn new_host(name: &str, shared: &Shared) -> Host {
    let host = Host {
        home: TempDir::new().unwrap(),
    };
    fs::create_dir(host.dir()).unwrap();
    host.keep_temporary_content();
    let config = Config::new_file(&name.parse().unwrap());
    let config = config.replace("automatic = true", "automatic = false");
    fs::write(host.dir().join("config.toml"), config).unwrap();
    let out = run(&host, &["setup", "--remote", &shared.address()]);
    assert_contains(&out, "Nothing is sent yet.");
    host
}

/// Changes the settings of this host.
fn set(host: &Host, from: &str, to: &str) {
    let path = host.dir().join("config.toml");
    let config = fs::read_to_string(&path).unwrap();
    assert!(config.contains(from));
    fs::write(&path, config.replacen(from, to, 1)).unwrap();
}

fn sync_by_itself(host: &Host) {
    set(host, "automatic = false", "automatic = true");
    set(host, "# seconds = 300", "seconds = 0");
}

/// Versions up to 1.0.0-alpha.7 did not write this file.
fn as_an_old_version_left_it(host: &Host) {
    fs::remove_file(host.dir().join("state/allowed.json")).unwrap();
}

fn work(host: &Host, line: &str) {
    let run = host.shell("bash", &format!("trops on\n{line}"));
    assert!(!run.err.contains("trops:"), "{}", run.err);
}

fn records(host: &Host) -> usize {
    host.logs().iter().map(Vec::len).sum()
}

fn wait_until(what: &str, is_done: impl Fn() -> bool) {
    for _ in 0..600 {
        if is_done() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("this did not happen: {what}");
}

fn terminal(host: &Host) -> Screen {
    let mut command = host.command(TROPS);
    command.arg("sync");
    Screen::new(command)
}

#[test]
fn without_an_answer_nothing_is_sent() {
    let shared = Shared::new();
    let two = Host::named("host2", &shared.path());
    work(&two, "echo two > f");
    run(&two, &["sync"]);
    let commits = shared.commits();

    let one = new_host("host1", &shared);
    work(&one, "echo secret1 > a\necho 2 > b\nrm b");
    let count = records(&one);
    let status = run(&one, &["status"]);
    assert_contains(&status, "Sending:   not allowed yet.");
    // Both show the same, also the file that is gone.
    for is_dry in [true, false] {
        let list = if is_dry {
            run(&one, &["sync", "--dry-run"])
        } else {
            not_allowed(&one)
        };
        let start = format!("To send to {}, branch main: ", shared.address());
        assert_contains(&list, &start);
        let content = format!("{count} records, and the content of 2 files");
        assert_contains(&list, &content);
        assert_contains(&list, "/a\n");
        assert_contains(&list, "/b\n");
        assert_contains(&list, "Sent:     0 records\n");
        // It is set to send only by hand.
        assert_contains(&list, "hard to take back.\n");
        assert!(!list.contains("by themselves"), "{list}");
        assert_eq!(list.contains("Received: 0 records"), !is_dry, "{list}");
        assert_eq!(shared.commits(), commits);
    }
    // The records of others can be read already.
    let log = run(&one, &["log", "--host", "host2", "--all"]);
    assert_contains(&log, "echo two > f");

    let out = run(&one, &["sync", "--yes"]);
    assert_contains(&out, "and the content of 2 files");
    assert_contains(&out, &format!("Sent:     {count} records\n"));
    assert!(shared.has("main", "secret1"));
    // From now on, there is no question.
    work(&one, "echo 3 > c");
    let out = run(&one, &["sync", "--dry-run"]);
    assert_contains(&out, "and the content of 1 file,");
    assert!(!out.contains("hard to take back"), "{out}");
    let out = run(&one, &["sync"]);
    assert!(!out.contains("To send"), "{out}");
    assert!(!out.contains("Sent:     0"), "{out}");
    assert!(!run(&one, &["status"]).contains("Sending:"));
}

/// The lines about what happens later, which are only for an automatic sync.
#[test]
fn the_question_says_that_later_records_are_sent_by_themselves() {
    const LATER: &str = "hard to take back.\nFrom then on, new records are sent by themselves.\nTo send only by hand: trops setup --sync manual\n";
    let shared = Shared::new();
    let one = new_host("host1", &shared);
    work(&one, "echo 1 > a");
    run(&one, &["setup", "--sync", "automatic"]);
    assert_contains(&run(&one, &["sync", "--dry-run"]), LATER);
    assert_contains(&not_allowed(&one), LATER);
    let mut screen = terminal(&one);
    let list = screen.wait_for("Send this? [y/N] ");
    assert_contains(&list.replace("\r\n", "\n"), LATER);
    screen.type_keys("n\n");
    screen.wait_for("Nothing was sent.");
    screen.child.wait().unwrap();

    // Both in one step: the setting comes first.
    let list = run(&one, &["setup", "--sync", "manual", "--yes"]);
    assert_contains(&list, "  Sync:      manual\n");
    assert_contains(&list, "hard to take back.\nThe next trops sync");
    run(&one, &["sync"]);

    let two = new_host("host2", &shared);
    work(&two, "echo 1 > a");
    let list = run(&two, &["setup", "--sync", "automatic", "--yes"]);
    assert_contains(&list, LATER);
    run(&two, &["sync"]);
    // It was asked once. Later lists do not repeat it.
    work(&two, "echo 2 > a");
    assert!(!run(&two, &["sync", "--dry-run"]).contains("by themselves"));
}

#[test]
fn a_person_is_asked() {
    let shared = Shared::new();
    let one = new_host("host1", &shared);
    work(&one, "echo 1 > a");
    for answer in ["n", "", "x"] {
        let mut screen = terminal(&one);
        let list = screen.wait_for("Send this? [y/N] ");
        assert_contains(&list, "/a\r\n");
        screen.type_keys(&format!("{answer}\n"));
        screen.wait_for("Nothing was sent.");
        assert!(screen.child.wait().unwrap().success());
        assert_eq!(shared.commits(), 0);
    }

    // Recording goes on during the question. A new version of a file that was
    // shown is fine, but the content of another file is not.
    let mut screen = terminal(&one);
    screen.wait_for("Send this? [y/N] ");
    work(&one, "echo 2 > a\necho late > b");
    screen.type_keys("y\n");
    let list = screen.wait_for("Send this? [y/N] ");
    assert_contains(&list, "This has changed in the meantime:");
    assert_contains(&list, "/b\r\n");
    assert_eq!(shared.commits(), 0);
    work(&one, "echo 3 > a");
    screen.type_keys("y\n");
    screen.wait_for(&format!("Sent:     {} records", records(&one)));
    assert!(screen.child.wait().unwrap().success());
    assert!(shared.has("main", "late"));
}

/// If the repository or the branch is changed during the question, the answer
/// does not count for the new one.
#[test]
fn the_answer_is_only_for_what_was_shown() {
    let (shared, other) = (Shared::new(), Shared::new());
    let one = new_host("host1", &shared);
    work(&one, "echo 1 > a");
    let mut screen = terminal(&one);
    screen.wait_for("Send this? [y/N] ");
    run(&one, &["setup", "--remote", &other.address()]);
    screen.type_keys("y\n");
    let list = screen.wait_for("Send this? [y/N] ");
    assert_contains(&list.replace("\r\n", ""), &other.address());
    screen.type_keys("n\n");
    screen.wait_for("Nothing was sent.");
    screen.child.wait().unwrap();
    assert_eq!(shared.commits() + other.commits(), 0);
}

#[test]
fn in_the_background_nothing_is_sent_until_it_is_allowed() {
    let shared = Shared::new();
    let one = new_host("host1", &shared);
    sync_by_itself(&one);
    work(&one, "echo 1 > a\necho 2 > a");
    assert_contains(&run(&one, &["log", "--all"]), "echo 2 > a");
    // The sync that `trops log` starts has ended.
    wait_until("the others were asked", || {
        one.dir().join("state/sync.json").exists()
    });
    std::thread::sleep(Duration::from_millis(1000));
    assert_eq!(shared.commits(), 0);
    let status = run(&one, &["status"]);
    assert!(!status.contains("Failed:"), "{status}");
    assert_contains(&status, "Sending:   not allowed yet.");

    run(&one, &["sync", "--yes"]);
    work(&one, "echo by-itself > a");
    wait_until("it is sent", || shared.has("main", "by-itself"));
}

#[test]
fn a_host_that_has_sent_before_goes_on() {
    // In the background, by hand, and if the shared repository was lost.
    for round in 0..3 {
        let shared = Shared::new();
        let one = Host::named("host1", &shared.path());
        let two = Host::named("host2", &shared.path());
        for host in [&one, &two, &one] {
            work(host, "echo 1 > a");
            run(host, &["sync"]);
        }
        run(&two, &["sync"]);
        as_an_old_version_left_it(&one);
        assert!(!run(&one, &["status"]).contains("Sending:"));
        match round {
            0 => {
                sync_by_itself(&one);
                work(&one, "echo new > a");
                wait_until("it is sent", || shared.has("main", "echo new"));
                continue;
            }
            1 => {}
            _ => {
                fs::remove_dir_all(shared.path()).unwrap();
                let args = ["init", "-q", "--bare", "-b", "main", "shared.git"];
                git(shared.0.path(), &args);
            }
        }
        work(&one, "echo new > a");
        let out = run(&one, &["sync"]);
        assert!(!out.contains("To send"), "{out}");
        assert!(shared.has("main", "echo new"));
        // This was written down, and does not depend on the branch any more.
        run(&one, &["setup", "--branch", "other"]);
        not_allowed(&one);
        run(&one, &["setup", "--branch", "main"]);
        run(&one, &["sync"]);
    }
}

#[test]
fn a_host_that_has_only_fetched_is_asked() {
    let shared = Shared::new();
    let two = Host::named("host2", &shared.path());
    work(&two, "echo 1 > a");
    run(&two, &["sync"]);
    let one = new_host("host1", &shared);
    work(&one, "echo 1 > a");
    run(&one, &["sync", "--dry-run"]);
    as_an_old_version_left_it(&one);
    not_allowed(&one);

    // The folder there is from another machine with the same name.
    let three = new_host("host3", &shared);
    let four = Host::named("host3", &shared.path());
    work(&four, "echo 1 > a");
    run(&four, &["sync"]);
    as_an_old_version_left_it(&three);
    git(&three.dir().join("repo"), &["fetch", "-q"]);
    assert_contains(&run(&three, &["status"]), "Sending:   not allowed yet.");
    assert_contains(&err(&trops(&three, &["sync"])), "already used");
}

#[test]
fn a_change_of_the_branch_or_the_repository_asks_again() {
    let (first, second) = (Shared::new(), Shared::new());
    let one = Host::named("host1", &first.path());
    let two = Host::named("host2", &first.path());
    for host in [&two, &one] {
        work(host, "echo 1 > a");
        run(host, &["sync"]);
    }
    let out = run(&one, &["setup", "--branch", "trops"]);
    assert_contains(&out, "Nothing is sent yet.");
    let list = not_allowed(&one);
    assert_contains(&list, "branch trops: ");
    // Those of others are not sent there.
    assert_contains(&list, "the content of 1 file,");
    assert!(!first.has("trops", ""));
    run(&one, &["sync", "--yes"]);

    // The one that was used before is still allowed.
    let out = run(&one, &["setup", "--branch", "main"]);
    assert!(!out.contains("Nothing is sent yet."), "{out}");
    work(&one, "echo back > a");
    run(&one, &["sync"]);
    assert!(first.has("main", "echo back"));

    // After a change of the repository, the records of other hosts that are
    // here are sent too, and the list says so.
    run(&one, &["setup", "--remote", &second.address()]);
    let list = not_allowed(&one);
    assert_contains(&list, "the content of 2 files,");
    assert_contains(&list, "/a (from host2)\n");
    assert_eq!(second.commits(), 0);
    run(&one, &["setup", "--remote", &first.address()]);
    run(&one, &["sync"]);

    // A copy of the first one is not the first one, whatever is in it.
    let copy = first.0.path().join("copy.git");
    let copy = copy.to_str().unwrap();
    git(
        first.0.path(),
        &["clone", "-q", "--bare", "shared.git", copy],
    );
    run(&one, &["setup", "--remote", copy]);
    not_allowed(&one);
}

#[test]
fn setup_can_allow_it() {
    let shared = Shared::new();
    let one = Host::new();
    let output = trops(&one, &["setup", "--yes"]);
    assert!(!output.status.success());
    assert_contains(&err(&output), "trops setup --remote <url> --yes");

    work(&one, "echo 1 > a");
    let out = run(&one, &["setup", "--remote", &shared.address(), "--yes"]);
    let count = records(&one);
    assert_contains(&out, &format!("{count} records, and the content of 1 file"));
    assert_contains(&out, "/a\n");
    let out = run(&one, &["setup", "--remote", &shared.address(), "--yes"]);
    assert!(!out.contains("To send"), "{out}");
    run(&one, &["sync"]);
    assert!(shared.commits() > 0);
    // It does not count for another branch.
    run(&one, &["setup", "--branch", "other"]);
    not_allowed(&one);
}

#[test]
fn archives_are_recorded_without_their_content() {
    let shared = Shared::new();
    let one = new_host("host1", &shared);
    // As before this was the default.
    set(&one, "allow = []", r#"allow = ["*.tgz"]"#);
    work(&one, "echo old-archive > old.tgz");
    set(&one, r#"allow = ["*.tgz"]"#, "allow = []");
    let line = "for f in new.tgz new.tar.gz new.zip; do :; done";
    work(
        &one,
        &format!(
            "{line}\necho new-archive > new.tgz\necho new-archive > new.tar.gz\necho new-archive > new.zip"
        ),
    );
    let log = run(&one, &["log", "--since", "1d", "--all"]);
    for name in ["new.tgz", "new.tar.gz", "new.zip"] {
        assert_contains(&log, &format!("{name} (created, secret"));
    }
    let list = not_allowed(&one);
    assert_contains(&list, "the content of 1 file,");
    assert_contains(&list, "/old.tgz\n");
    run(&one, &["sync", "--yes"]);
    let blobs = git(&shared.path(), &["log", "-p", "main", "--", "host1/files"]);
    assert_contains(&blobs, "old-archive");
    assert!(!blobs.contains("new-archive"), "{blobs}");
}
