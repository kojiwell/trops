//! `trops remove` deletes the records of files, with their content.

mod common;

use std::fs::{self, File};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use common::{Host, Screen, TROPS, assert_contains};
use tempfile::TempDir;
use trops::config::TropsDir;
use trops::git::{Repo, blob_id};
use trops::record::{Details, Record};

fn trops(host: &Host, args: &[&str]) -> Output {
    host.command(TROPS).args(args).output().unwrap()
}

/// It must work, and nothing may be wrong.
#[track_caller]
fn run(host: &Host, args: &[&str]) -> String {
    let output = trops(host, args);
    let error = text(&output.stderr);
    assert!(output.status.success(), "{args:?}: {error}");
    text(&output.stdout)
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn git(place: &Path, args: &[&str]) -> String {
    let output = Command::new("git").current_dir(place).args(args).output();
    let output = output.unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        text(&output.stderr)
    );
    text(&output.stdout)
}

fn shared() -> (TempDir, PathBuf) {
    let place = TempDir::new().unwrap();
    let path = place.path().join("shared.git");
    git(
        place.path(),
        &["init", "-q", "--bare", path.to_str().unwrap()],
    );
    (place, path)
}

fn records(host: &Host) -> Vec<Record> {
    host.logs().into_iter().flatten().collect()
}

/// The ends of the recorded paths.
fn files(host: &Host) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for record in records(host) {
        if let Details::File(file) = record.details {
            names.push(file.path.rsplit('/').next().unwrap().to_owned());
        }
    }
    names.sort();
    names
}

/// All objects of a repository as text, also those that nothing leads to.
fn objects(repo: &Path) -> String {
    let format = "--batch-check=%(objecttype) %(objectname)";
    let list = git(repo, &["cat-file", "--batch-all-objects", format]);
    list.lines()
        .map(|line| {
            let (kind, id) = line.split_once(' ').unwrap();
            line.to_owned()
                + "\n"
                + &git(
                    repo,
                    &["cat-file", if kind == "tree" { "-p" } else { kind }, id],
                )
        })
        .collect()
}

/// What the branch leads to.
fn history(repo: &Path, branch: &str) -> String {
    let ids = git(repo, &["rev-list", "--objects", branch]);
    let ids = ids.lines().map(|line| line.split(' ').next().unwrap());
    ids.map(|id| git(repo, &["cat-file", "-p", id]) + "\n")
        .collect()
}

/// All versions of files that the remaining records mention are there.
#[track_caller]
fn assert_complete(host: &Host) {
    let repo = Repo::new(host.dir().join("repo"));
    for record in records(host) {
        let blobs = match record.details {
            Details::File(file) => {
                let states = [file.before, file.after].into_iter().flatten();
                states.filter_map(|state| state.blob).collect()
            }
            Details::Output(output) => vec![output.blob],
            _ => Vec::new(),
        };
        for blob in blobs {
            assert!(repo.content(&blob).is_ok(), "{blob} is missing");
        }
    }
    git(&host.dir().join("repo"), &["fsck", "--strict"]);
}

/// Numbers are never given twice, and only file records can be missing.
#[track_caller]
fn assert_numbers(host: &Host) {
    for log in host.logs() {
        let numbers: Vec<u64> = log.iter().map(|record| record.id.number).collect();
        assert!(numbers.is_sorted_by(|a, b| a < b), "{numbers:?}");
    }
}

#[test]
fn nothing_is_left_of_what_was_not_sent() {
    let host = Host::new();
    let line = "trops on\necho first-words >f.txt\necho second-words >f.txt\n\
                echo 1 >g\ntrops capture -- echo kept\necho 2 >g\necho third-words >f.txt";
    // Its last record is one of the deleted ones.
    let mut shell = common::terminal(&host, "bash");
    for line in line.lines().skip(1) {
        shell.type_keys(&format!("{line}\n"));
        shell.wait_for("ready> ");
    }
    let before = records(&host);
    let last = before.last().unwrap();
    assert!(matches!(&last.details, Details::File(file) if file.path.ends_with("f.txt")));

    let out = run(&host, &["remove", "--yes", "f.txt"]);
    assert_contains(&out, "Deleted 3 records of 1 file.");
    assert_contains(
        &out,
        "3 commands that contain the name of a deleted file stay.",
    );
    assert_contains(
        &out,
        "/f.txt is not recorded from now on. To record it again",
    );
    assert!(!out.contains("sent"), "{out}");
    assert!(host.home.path().join("f.txt").exists());

    let left = records(&host);
    let expected: Vec<&Record> = before
        .iter()
        .filter(|record| !matches!(&record.details, Details::File(file) if file.path.ends_with("f.txt")))
        .collect();
    assert_eq!(left.iter().collect::<Vec<_>>(), expected);

    // The session was open the whole time, and goes on after the last number.
    shell.type_keys("echo fourth-words >f.txt; echo 3 >g\n");
    shell.wait_for("ready> ");
    shell.type_keys("exit\n");
    shell.child.wait().unwrap();
    let after = records(&host);
    assert!(after.len() > left.len());
    assert_eq!(after[left.len()].id.number, last.id.number + 1);
    assert_numbers(&host);
    assert_complete(&host);
    assert_eq!(files(&host), ["g", "g", "g"]);

    let repo = host.dir().join("repo");
    let all = objects(&repo);
    assert!(!all.contains("words"), "{all}");
    assert!(!all.contains("f.txt"), "{all}");
    for name in [
        "logs/HEAD",
        "logs/refs/heads/main",
        "COMMIT_EDITMSG",
        "index",
    ] {
        let found = fs::read(repo.join(".git").join(name)).unwrap_or_default();
        assert!(!text(&found).contains("f.txt"), "{name}");
    }
    assert_contains(&git(&repo, &["log", "--format=%s"]), "Record /");
    assert!(!host.dir().join("state/deleted.json").exists());

    // The views cope with it.
    let list = run(&host, &["log", "--all"]);
    assert_contains(&list, "echo third-words >f.txt");
    let id = last.id.number.to_string();
    assert!(!trops(&host, &["show", &id]).status.success());
    assert!(run(&host, &["files"]).contains("/g\n"));
    assert!(!run(&host, &["files"]).contains("f.txt"));
    run(&host, &["files", "--check"]);
    run(&host, &["status"]);
    let again = run(&host, &["remove", "f.txt"]);
    assert_contains(&again, "/f.txt was already removed.");

    // It can be recorded again, and is not deleted by what comes later.
    let home = host.home.path();
    host.shell(
        "bash",
        "trops on\ntrops add f.txt\necho fifth-words >f.txt\necho 1 >h",
    );
    run(&host, &["remove", "--yes", "h"]);
    assert_eq!(files(&host), ["f.txt", "f.txt", "g", "g", "g"]);
    assert_complete(&host);
    assert!(home.join("h").exists());
}

#[test]
fn content_that_is_still_needed_stays() {
    let host = Host::new();
    host.shell(
        "bash",
        "trops on\necho same >f\necho same >g\ntrops capture -- echo same\necho same >k\necho other >g",
    );
    let repo = Repo::new(host.dir().join("repo"));
    // Without a commit, as an output that was just kept.
    let stored = repo.store(b"stored\n").unwrap();
    let garbage = repo.store(b"garbage\n").unwrap();
    fs::write(
        host.dir().join("state/some.json"),
        format!("[\"{stored}\"]"),
    )
    .unwrap();
    run(&host, &["remove", "--yes", "f", "k"]);
    assert_complete(&host);
    assert_eq!(repo.content(&blob_id(b"same\n")).unwrap(), b"same\n");
    assert_eq!(repo.content(&stored).unwrap(), b"stored\n");
    assert!(repo.content(&garbage).is_err());
    // Now they are all in one pack.
    let stored = repo.store(b"garbage\n").unwrap();
    git(&host.dir().join("repo"), &["repack", "-d", "-q"]);
    run(&host, &["remove", "--yes", "g"]);
    assert!(repo.content(&stored).is_err());
    assert_complete(&host);
    // The output still has it.
    assert!(repo.content(&blob_id(b"same\n")).is_ok());
    assert!(repo.content(&blob_id(b"other\n")).is_err());
}

#[test]
fn directories() {
    let host = Host::new();
    let home = host.home.path().canonicalize().unwrap();
    fs::create_dir_all(home.join("a/b/.git")).unwrap();
    fs::create_dir_all(home.join("a/bc")).unwrap();
    symlink(home.join("a"), home.join("link")).unwrap();
    host.shell(
        "bash",
        "trops on\necho 1 >a/b/one\necho 1 >link/b/two\necho 1 >a/b/.git/three\n\
         echo 1 >a/bc/four\necho 1 >a/b.five\nmkdir gone\necho 1 >gone/six\nrm -r gone",
    );
    let all = files(&host).len();
    let out = run(&host, &["remove", "--dry-run", "a/b/"]);
    assert_contains(&out, "To delete: 3 records of 3 files, with");
    assert_contains(&out, "/link/b/two (1 record)\n");
    assert_contains(&out, "Nothing was deleted.");
    assert_eq!(files(&host).len(), all);

    let out = run(&host, &["remove", "--yes", "a/b"]);
    assert_contains(
        &out,
        "/a/b are not recorded from now on, and neither are new ones.",
    );
    let left = files(&host);
    assert!(left.contains(&"four".to_owned()) && left.contains(&"b.five".to_owned()));
    assert_eq!(left.len(), all - 3);
    // This one is only known from the records.
    run(&host, &["remove", "--yes", "gone"]);
    assert_eq!(files(&host), ["b.five", "four"]);
    let repo = objects(&host.dir().join("repo"));
    for name in ["\tone\n", "\ttwo\n", "\tthree\n", "\tsix\n"] {
        assert!(!repo.contains(name), "{name}");
    }
    assert_complete(&host);

    // New files are not recorded, by any name of the directory.
    host.shell(
        "bash",
        "trops on\necho 1 >a/b/new\necho 1 >link/b/new\necho 2 >a/bc/four",
    );
    assert_eq!(files(&host), ["b.five", "four", "four"]);
    // One file of it, and then all.
    host.shell(
        "bash",
        "trops on\ntrops add a/b/new\necho 2 >a/b/new\necho 2 >a/b/one",
    );
    assert_eq!(files(&host), ["b.five", "four", "four", "new", "new"]);
    let run_again = host.shell("bash", "trops on\ntrops add a/b\necho 3 >a/b/one");
    assert_contains(&run_again.out, "/a/b are recorded again from now on.");
    assert_eq!(files(&host).len(), 6);

    // Another name of it counts as well.
    let out = run(&host, &["remove", "--dry-run", "link"]);
    assert_contains(&out, "To delete: 6 records of 4 files");
    assert_contains(&out, "These are all files that were recorded here.");
    let out = run(&host, &["remove", "--yes", "/"]);
    assert_contains(&out, "Deleted 6 records of 4 files.");
    host.shell("bash", "trops on\necho 5 >new-one");
    assert!(files(&host).is_empty());

    // The same is true for a file.
    host.shell(
        "bash",
        "trops on\ntrops add /\necho 1 >a/bc/x\necho 2 >link/bc/x",
    );
    let out = run(&host, &["remove", "--yes", "a/bc/x"]);
    assert_contains(&out, "Deleted 2 records of 2 files.");
    assert_complete(&host);
}

/// Everything in the directory of trops, except for the locks.
fn snapshot(host: &Host) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    let mut directories = vec![host.dir()];
    while let Some(directory) = directories.pop() {
        for entry in fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                directories.push(path);
            } else if path.extension().is_none_or(|end| end != "lock") {
                let content = fs::read(&path).unwrap();
                found.push((path, content));
            }
        }
    }
    found.sort();
    found
}

#[test]
fn it_asks_first() {
    let host = Host::new();
    let lines: String = (10..22)
        .map(|number| format!("\necho 1 >d/f{number}"))
        .collect();
    host.shell("bash", &format!("mkdir d\ntrops on{lines}"));
    let before = snapshot(&host);

    // Nobody is there to ask.
    let output = trops(&host, &["remove", "d"]);
    assert!(!output.status.success());
    let message = text(&output.stderr);
    assert_contains(&message, "To delete: 12 records of 12 files");
    assert_contains(&message, "and 2 more.");
    assert_contains(&message, "there is no terminal to ask in");
    assert!(run(&host, &["remove", "--dry-run", "d"]).contains("/d/f21 (1 record)"));
    assert_eq!(snapshot(&host), before);
    assert!(
        !trops(&host, &["remove", "--dry-run", "--keep-records", "d"])
            .status
            .success()
    );

    let ask = |answer: &str| {
        let mut command = host.command(TROPS);
        command.args(["remove", "d"]);
        let mut screen = Screen::new(command);
        let seen = screen.wait_for("cannot be brought back. [y/N] ");
        assert_contains(&seen, "12 records of 12 files");
        screen.type_keys(answer);
        screen.wait_for(if answer == "y\n" {
            "Deleted 12 records"
        } else {
            "Nothing was deleted"
        });
        assert!(screen.child.wait().unwrap().success());
    };
    ask("\n");
    assert_eq!(snapshot(&host), before);
    ask("y\n");
    assert!(files(&host).is_empty());
    // Nothing to ask about.
    assert!(run(&host, &["remove", "d"]).contains("already removed"));
}

#[test]
fn the_other_hosts_lose_them_too() {
    let (_place, remote) = shared();
    let (one, two) = (Host::named("host1", &remote), Host::named("host2", &remote));
    one.shell(
        "bash",
        "trops on\ntrops tag a#1\necho sent-words >f\necho 1 >g",
    );
    two.shell(
        "bash",
        "trops on\ntrops tag a#1\necho two-words >f\necho 1 >own",
    );
    for host in [&one, &two, &one] {
        run(host, &["sync"]);
    }
    let of_one = ["files", "--host", "host1"];
    assert_contains(&run(&two, &of_one), "/f\n");
    let sent = git(&remote, &["rev-parse", "main"]);

    one.shell(
        "bash",
        "trops on\ntrops tag a#1\necho unsent-words >f\necho 2 >g",
    );
    let path = one.home.path().join("f");
    let out = run(&one, &["remove", "--dry-run", path.to_str().unwrap()]);
    assert_contains(&out, "Some of this was already sent.");
    assert_contains(&out, "change the password");
    // An open session of the other host has read everything until here.
    let mut reader = common::terminal(&two, "bash");
    let read = "trops tag a#1; trops log --unread --all; echo do''ne\n";
    reader.type_keys(read);
    assert_contains(&reader.wait_for("done\r\n"), "sent-words");
    reader.wait_for("ready> ");
    let two_before = records(&two);
    run(&one, &["remove", "--yes", path.to_str().unwrap()]);
    let here = objects(&one.dir().join("repo"));
    assert!(here.contains("sent-words\n") && !here.contains("unsent-words\n"));
    assert_contains(&run(&one, &["status"]), " to send");
    assert_complete(&one);

    let out = run(&one, &["sync"]);
    assert_contains(&out, "Received: 0 records");
    assert_contains(&run(&one, &["status"]), "nothing to send");
    let out = run(&two, &["sync"]);
    assert!(!out.contains("host1/f"), "{out}");
    // The history of the shared repository goes on from what was sent.
    git(
        &remote,
        &["merge-base", "--is-ancestor", sent.trim(), "main"],
    );
    assert!(!history(&remote, "main").contains("unsent-words\n"));
    let there = git(&remote, &["ls-tree", "-r", "--name-only", "main"]);
    assert!(
        !there
            .lines()
            .any(|line| line.starts_with("host1/") && line.ends_with("/f")),
        "{there}"
    );
    assert!(
        there
            .lines()
            .any(|line| line.starts_with("host2/") && line.ends_with("/f"))
    );
    for host in [&one, &two] {
        let list = run(host, &of_one);
        assert!(!list.contains("/f\n") && list.contains("/g\n"), "{list}");
        run(host, &["log", "--tag", "a#1", "--all"]);
        assert_complete(host);
    }
    assert_eq!(records(&two), two_before);
    // What is new is still found, and nothing twice.
    reader.type_keys("trops log --unread --all; echo do''ne\n");
    let unread = reader.wait_for("done\r\n");
    assert_contains(&unread, "echo 2 >g");
    assert!(!unread.contains("echo 1 >g"), "{unread}");
    drop(reader);
    assert_contains(&run(&two, &["files"]), "/f\n");
    let logs = git(&remote, &["show", "main:host1/root.json"]);
    assert_contains(&logs, "host1");

    // Nothing of it comes back.
    one.shell("bash", "trops on\necho 3 >g\necho again >f");
    two.shell("bash", "trops on\necho 3 >own");
    for host in [&two, &one, &two] {
        assert!(!run(host, &["sync"]).contains("another machine"));
        assert!(!run(host, &of_one).contains("/f\n"));
    }
    assert_eq!(files(&one).iter().filter(|name| *name == "f").count(), 0);
}

/// All that was sent is in the history of one repository, but it must not get
/// into the next one. The other host has a copy of the history, too.
#[test]
fn another_repository_or_branch_does_not_get_them() {
    let new = |remote: &Path| {
        let (one, two) = (Host::named("host1", remote), Host::named("host2", remote));
        one.shell("bash", "trops on\necho sent-words >f\necho 1 >g");
        two.shell("bash", "trops on\necho 1 >own");
        for host in [&one, &two, &one] {
            run(host, &["sync"]);
        }
        run(&one, &["remove", "--yes", "f"]);
        (one, two)
    };
    let (_place, first) = shared();
    let (_other, second) = shared();
    let (one, two) = new(&first);
    // Both the deletion before and the one after a sync are of this kind.
    run(&one, &["sync"]);
    run(&two, &["sync"]);
    let url = second.to_str().unwrap();
    for host in [&one, &two, &one] {
        let out = run(host, &["setup", "--remote", url, "--yes"]);
        assert!(!out.contains("/f\n"), "{out}");
        run(host, &["sync"]);
    }
    assert!(!history(&second, "main").contains("sent-words\n"));
    let there = git(&second, &["ls-tree", "-r", "--name-only", "main"]);
    assert_contains(&there, "/g\n");
    assert_contains(&there, "/own\n");
    // And back to the first one.
    one.shell("bash", "trops on\necho 2 >g");
    let url = first.to_str().unwrap();
    for host in [&one, &two] {
        run(host, &["setup", "--remote", url, "--yes"]);
        run(host, &["sync"]);
        assert_complete(host);
    }
    assert!(!run(&two, &["files", "--host", "host1"]).contains("/f\n"));

    let (_place, remote) = shared();
    let (one, two) = new(&remote);
    for host in [&one, &two] {
        run(host, &["setup", "--branch", "next", "--yes"]);
        run(host, &["sync"]);
    }
    assert!(!history(&remote, "next").contains("sent-words\n"));
    for host in [&one, &two] {
        run(host, &["setup", "--branch", "main", "--yes"]);
        run(host, &["sync"]);
        assert_complete(host);
    }
    assert!(!run(&two, &["files", "--host", "host1"]).contains("/f\n"));
}

/// Stands in for Git, and stops trops with the call of this number.
struct Stopper {
    place: TempDir,
}

impl Stopper {
    fn new() -> Self {
        let place = TempDir::new().unwrap();
        let real = Command::new("sh").args(["-c", "command -v git"]).output();
        let real = text(&real.unwrap().stdout);
        let script = format!(
            "#!/bin/sh\nif [ -n \"$ONLY\" ] && [ \"$3\" != \"$ONLY\" ]; then exec {real} \"$@\"; fi\n\
             echo >>\"$CALLS\"\nif [ $(wc -l <\"$CALLS\") -eq $STOP_AT ]; then\n\
             if [ $WHEN = slowly ]; then kill -9 $PPID; sleep 2; {real} \"$@\"; echo >\"$HOME/done\"; exit; fi\n\
             [ $WHEN = before ] || {real} \"$@\" >/dev/null\nkill -9 $PPID\nexit 1\nfi\nexec {real} \"$@\"\n",
            real = real.trim()
        );
        let path = place.path().join("git");
        fs::write(&path, script).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        Self { place }
    }

    /// Returns whether it was stopped.
    fn run(&self, host: &Host, args: &[&str], only: &str, at: usize, when: &str) -> bool {
        let calls = host.home.path().join("calls");
        let _ = fs::remove_file(&calls);
        let mut path = self.place.path().as_os_str().to_owned();
        path.push(":");
        path.push(std::env::var_os("PATH").unwrap());
        let mut command = host.command(TROPS);
        command.args(args).env("PATH", path).env("CALLS", calls);
        command.env("ONLY", only).env("WHEN", when);
        command.env("STOP_AT", at.to_string());
        let output = command.output().unwrap();
        let error = text(&output.stderr);
        assert!(
            output.status.success() || output.status.code().is_none(),
            "{error}"
        );
        output.status.code().is_none()
    }
}

fn copy_of(host: &Host) -> Host {
    let copy = Host {
        home: TempDir::new().unwrap(),
    };
    let from = host.home.path().join(".");
    let status = Command::new("cp")
        .arg("-Rp")
        .arg(from)
        .arg(copy.home.path())
        .status();
    assert!(status.unwrap().success());
    copy
}

/// Stops it with every call of Git, and runs it again each time.
fn stop_everywhere(host: &Host, remote: Option<&Path>, when: &str) {
    let stopper = Stopper::new();
    let path = host.home.path().canonicalize().unwrap().join("f");
    let path = path.to_str().unwrap();
    let expected = {
        let done = copy_of(host);
        run(&done, &["remove", "--yes", path]);
        done.logs().into_iter().flatten().collect::<Vec<_>>()
    };
    let is_done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        for start in 1..=2 {
            let (stopper, expected, is_done) = (&stopper, &expected, &is_done);
            scope.spawn(move || {
                let mut at = start;
                while !is_done.load(Ordering::Relaxed) {
                    let copy = copy_of(host);
                    // Otherwise, the copies would look like different machines.
                    if let Some(remote) = remote {
                        let own = copy.home.path().join("shared.git");
                        let status = Command::new("cp").arg("-R").args([remote, &own]).status();
                        assert!(status.unwrap().success());
                        let repo = copy.dir().join("repo");
                        git(
                            &repo,
                            &["remote", "set-url", "origin", own.to_str().unwrap()],
                        );
                        // As if it was allowed for this one, too.
                        fs::remove_file(copy.dir().join("state/allowed.json")).unwrap();
                    }
                    if !stopper.run(&copy, &["remove", "--yes", path], "", at, when) {
                        is_done.store(true, Ordering::Relaxed);
                        assert!(at > 15, "only {at} calls");
                        break;
                    }
                    // Until this is there, nothing was deleted yet, and a sync
                    // still sends everything.
                    let is_begun = copy.dir().join("state/deleted.json").exists();
                    let is_sent = remote.is_some() && at % 4 < 2;
                    // Work goes on in between, and either of these finishes it.
                    copy.shell("bash", "trops on\necho between >between");
                    if is_sent {
                        run(&copy, &["sync"]);
                    }
                    run(&copy, &["remove", "--yes", path]);
                    assert!(
                        !trops(&copy, &["status"])
                            .stderr
                            .starts_with(b"trops: warning")
                    );
                    let left: Vec<Record> = records(&copy);
                    for record in expected {
                        assert!(left.contains(record), "{at}: {record:?}");
                    }
                    let names = files(&copy);
                    assert!(names.contains(&"between".to_owned()), "{at}: {names:?}");
                    assert!(!names.contains(&"f".to_owned()), "{at}: {names:?}");
                    let all = objects(&copy.dir().join("repo"));
                    assert_eq!(all.contains("unsent-words\n"), is_sent && !is_begun, "{at}");
                    assert_eq!(all.contains("\nsent-words\n"), remote.is_some(), "{at}");
                    assert_numbers(&copy);
                    assert_complete(&copy);
                    at += 2;
                }
            });
        }
    });
}

#[test]
fn stopped_on_one_host() {
    let host = Host::new();
    host.shell(
        "bash",
        "trops on\necho unsent-words >f\necho 1 >g\necho 2 >f\necho 2 >g",
    );
    stop_everywhere(&host, None, "before");
    stop_everywhere(&host, None, "after");
}

#[test]
fn stopped_with_a_shared_repository() {
    let (_place, remote) = shared();
    let host = Host::named("host1", &remote);
    host.shell("bash", "trops on\necho sent-words >f\necho 1 >g");
    run(&host, &["sync"]);
    host.shell("bash", "trops on\necho unsent-words >f\necho 2 >g");
    stop_everywhere(&host, Some(&remote), "before");
}

/// Git goes on for a moment when only trops is stopped. What is recorded then
/// waits, because Git would remove what no commit has yet.
#[test]
fn stopped_while_git_goes_on() {
    let host = Host::new();
    host.shell("bash", "trops on\necho 1 >f\necho 1 >g");
    // The copies have the records of this place.
    let path = host.home.path().canonicalize().unwrap().join("f");
    let remove = ["remove", "--yes", path.to_str().unwrap()];
    // Very rarely, the one that stands in for Git is gone as well, and then
    // there is nothing to wait for.
    let stop = |only| {
        let copy = copy_of(&host);
        assert!(Stopper::new().run(&copy, &remove, only, 1, "slowly"));
        let done = copy.home.path().join("done");
        let run = copy.shell("bash", "trops on\necho 2 >g");
        if done.exists() {
            return Some(copy);
        }
        std::thread::sleep(Duration::from_secs(10));
        assert!(!done.exists(), "{only}: too early\n{}", run.err);
        None
    };
    for only in ["repack", "prune"] {
        let copy = (0..3).find_map(|_| stop(only)).expect(only);
        assert_eq!(files(&copy).iter().filter(|name| *name == "g").count(), 2);
        run(&copy, &remove);
        assert_eq!(files(&copy), ["g", "g"]);
        assert_complete(&copy);
    }
}

/// What was deleted once is left out of every later commit, but not if it was
/// recorded again.
#[test]
fn recorded_again() {
    let (_place, remote) = shared();
    let host = Host::named("host1", &remote);
    host.shell("bash", "trops on\necho 1 >f\necho 1 >g");
    run(&host, &["remove", "--yes", "f"]);
    host.shell("bash", "trops on\ntrops add f\necho 2 >f");
    run(&host, &["remove", "--yes", "g"]);
    assert_eq!(files(&host), ["f", "f"]);
    assert_complete(&host);
    run(&host, &["sync"]);
    assert_complete(&host);
    assert_contains(
        &git(&remote, &["ls-tree", "-r", "--name-only", "main"]),
        "/f\n",
    );
}

/// The content is committed before the record is written. A deletion in between
/// would find content that belongs to no record.
#[test]
fn recording_and_deleting_wait_for_each_other() {
    let host = Host::new();
    host.shell("bash", "trops on\necho 1 >f\necho 1 >g");
    let id = run(&host, &["on", "--print-session"]);
    let assert_waits = |lock: File, args: &[&str]| {
        let mut command = host.command(TROPS);
        command.args(args).env("TROPS_SESSION", id.trim());
        let mut child = command.stdout(Stdio::null()).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(child.try_wait().unwrap(), None, "{args:?}");
        drop(lock);
        assert!(child.wait().unwrap().success());
    };
    let dir = TropsDir::from_env(Some(host.dir().into()), None).unwrap();
    let recording = trops::deletion::recording(&dir).unwrap();
    assert_waits(recording, &["remove", "--yes", "f"]);
    let deleting = || {
        let lock = File::open(dir.recording_lock()).unwrap();
        lock.lock().unwrap();
        lock
    };
    assert_waits(deleting(), &["add", "g"]);
    assert_waits(deleting(), &["capture", "--", "echo", "kept"]);
    let mut before = host.command(TROPS);
    before.args(["record-file", "--before", "g"]);
    let status = before.env("TROPS_SESSION", id.trim()).status();
    assert!(status.unwrap().success());
    fs::write(host.home.path().join("g"), "2").unwrap();
    assert_waits(deleting(), &["record-file", "g"]);
    assert_eq!(files(&host), ["g", "g"]);
}

/// The other hosts must not wait for the next record.
#[test]
fn it_is_sent_by_itself() {
    let (_place, remote) = shared();
    let host = Host::named("host1", &remote);
    host.shell("bash", "trops on\necho 1 >f\necho 1 >g");
    run(&host, &["sync"]);
    let config = host.dir().join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        text.replace("automatic = false", "automatic = true"),
    )
    .unwrap();
    run(&host, &["remove", "--yes", "f"]);
    assert_contains(&run(&host, &["status"]), "a deletion to send");
    let end = Instant::now() + Duration::from_secs(40);
    while git(&remote, &["ls-tree", "-r", "--name-only", "main"]).contains("/f\n") {
        assert!(Instant::now() < end, "it was not sent");
        std::thread::sleep(Duration::from_millis(200));
    }
    // Until the sync is over, because it still uses the directory.
    while !run(&host, &["status"]).contains("nothing to send") {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// The names of files can be anything, also in the script for Git.
#[test]
fn odd_names() {
    let host = Host::new();
    let lines = r#"trops on
echo 1 >'a "b" \n ä'; echo 1 >"it's"
echo 2 >'a "b" \n ä'
echo 1 >'x
y'
echo 2 >"it's"
"#;
    host.shell("bash", lines);
    assert_eq!(files(&host).len(), 5);
    let out = run(&host, &["remove", "--yes", "it's"]);
    assert_contains(&out, "Deleted 2 records");
    assert_contains(&out, "2 commands");
    assert_eq!(files(&host).len(), 3);
    assert_complete(&host);
    let repo = host.dir().join("repo");
    let there = git(&repo, &["ls-tree", "-r", "-z", "--name-only", "HEAD"]);
    assert_contains(&there, "/a \"b\" \\n ä\0");
    assert_contains(&there, "/x\ny\0");
    run(&host, &["remove", "--yes", "a \"b\" \\n ä"]);
    let there = git(&repo, &["log", "--format=", "--name-only", "-z"]);
    assert!(!there.contains("\"b\"") && there.contains("/x\ny\0"));
    assert_complete(&host);
}

/// The push was stopped, and nobody knows whether it has arrived.
#[test]
fn an_unknown_push() {
    for (when, has_arrived) in [("before", false), ("after", true)] {
        let (_place, remote) = shared();
        let host = Host::named("host1", &remote);
        host.shell("bash", "trops on\necho 1 >g");
        run(&host, &["sync"]);
        host.shell("bash", "trops on\necho maybe-words >f");
        assert!(Stopper::new().run(&host, &["sync"], "push", 1, when));
        assert_eq!(
            history(&remote, "main").contains("maybe-words\n"),
            has_arrived
        );
        assert_contains(&run(&host, &["remove", "--yes", "f"]), "already sent");
        let out = run(&host, &["sync"]);
        assert!(!out.contains("another machine"), "{out}");
        assert_eq!(
            history(&remote, "main").contains("maybe-words\n"),
            has_arrived
        );
        let here = objects(&host.dir().join("repo"));
        assert_eq!(here.contains("maybe-words\n"), has_arrived);
        assert!(!git(&remote, &["ls-tree", "-r", "--name-only", "main"]).contains("/f\n"));
        assert_complete(&host);
    }
}

/// Another machine has the same name, so the records of this one stay here.
#[test]
fn records_that_are_never_sent() {
    let (_place, remote) = shared();
    let one = Host::named("host1", &remote);
    one.shell("bash", "trops on\necho theirs-words >f");
    run(&one, &["sync"]);
    let config = fs::read_to_string(one.dir().join("config.toml")).unwrap();
    let place = Host {
        home: TempDir::new().unwrap(),
    };
    fs::create_dir(place.dir()).unwrap();
    fs::write(place.dir().join("config.toml"), config).unwrap();
    place.setup(&[]);
    place.setup(&["--workspace", "w"]);
    place.shell("bash", "trops on\necho kept-words >f\necho 1 >g");
    let url = remote.to_str().unwrap();
    // Not known to `trops setup`, as if the network was down.
    git(&place.dir().join("repo"), &["remote", "add", "origin", url]);
    let fetch = "+refs/heads/main:refs/remotes/origin/main";
    git(
        &place.dir().join("repo"),
        &["config", "remote.origin.fetch", fetch],
    );
    let output = trops(&place, &["sync", "--yes"]);
    assert_contains(&text(&output.stderr), "another machine uses this name");
    let repo = place.dir().join("repo");
    assert!(objects(&repo).contains("kept-words\n"));

    run(&place, &["remove", "--yes", "f"]);
    let left = objects(&repo);
    assert!(!left.contains("kept-words\n"));
    assert!(left.contains("theirs-words\n"));
    assert_eq!(files(&place), ["g"]);
    assert_complete(&place);
    run(&place, &["sync"]);
    let there = git(&remote, &["show", "main:host1/root.json"]);
    assert_contains(&there, "host1");
    assert_contains(&history(&remote, "main"), "theirs-words\n");
    let names = git(&remote, &["ls-tree", "-r", "--name-only", "main"]);
    assert_contains(&names, "/f\n");
}

/// Several shells record while something is deleted again and again, and the
/// records go to the shared repository.
#[test]
fn at_the_same_time() {
    let (_place, remote) = shared();
    let host = Host::named("host1", &remote);
    let end = Instant::now() + Duration::from_secs(6);
    let is_over = || Instant::now() > end;
    let counts: Vec<usize> = std::thread::scope(|scope| {
        let shells: Vec<_> = (0..2)
            .map(|shell| {
                let host = &host;
                scope.spawn(move || {
                    let mut count = 0;
                    while !is_over() {
                        let lines = format!(
                            "trops on\necho {count} >keep{shell}\necho {count} >drop{shell}\n\
                             echo x{count} >keep{shell}\ntrops capture -- echo out{shell}-{count}"
                        );
                        let run = host.shell("bash", &lines);
                        assert!(!run.err.contains("trops:"), "{}", run.err);
                        count += 1;
                    }
                    count
                })
            })
            .collect();
        scope.spawn(|| {
            while !is_over() {
                run(&host, &["sync"]);
            }
        });
        scope.spawn(|| {
            while !is_over() {
                // It fails as long as one of them was never there.
                trops(&host, &["remove", "--yes", "drop0", "drop1"]);
                for name in ["drop0", "drop1"] {
                    if host.home.path().join(name).exists() {
                        let run = host.shell("bash", &format!("trops on\ntrops add {name}"));
                        assert!(!run.err.contains("trops:"), "{}", run.err);
                    }
                }
            }
        });
        shells
            .into_iter()
            .map(|shell| shell.join().unwrap())
            .collect()
    });
    run(&host, &["remove", "--yes", "drop0", "drop1"]);
    let names = files(&host);
    for (shell, count) in counts.iter().enumerate() {
        let name = format!("keep{shell}");
        assert_eq!(
            names.iter().filter(|found| **found == name).count(),
            2 * count
        );
    }
    assert!(!names.iter().any(|name| name.starts_with("drop")));
    let outputs = records(&host);
    let outputs = outputs
        .iter()
        .filter(|record| matches!(record.details, Details::Output(_)));
    assert_eq!(outputs.count(), counts.iter().sum::<usize>());
    assert_numbers(&host);
    assert_complete(&host);
    run(&host, &["sync"]);
    let there = git(&remote, &["ls-tree", "-r", "--name-only", "main"]);
    assert!(!there.contains("/drop"), "{there}");
}
