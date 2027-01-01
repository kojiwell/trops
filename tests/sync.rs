//! Several hosts that share their records through one Git repository.

mod common;

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use common::{Host, Screen, TROPS, assert_contains};
use std::time::{Duration, Instant};

use tempfile::TempDir;
use trops::git::Repo;
use trops::record::{Details, Record};

struct Shared {
    place: TempDir,
}

impl Shared {
    fn new() -> Self {
        let shared = Self {
            place: TempDir::new().unwrap(),
        };
        shared.create();
        shared
    }

    fn create(&self) {
        let path = self.path();
        // The name of its first branch must not matter.
        git(
            self.place.path(),
            &[
                "init",
                "-q",
                "--bare",
                "-b",
                "other",
                path.to_str().unwrap(),
            ],
        );
    }

    fn path(&self) -> PathBuf {
        self.place.path().join("shared.git")
    }

    fn git(&self, args: &[&str]) -> String {
        git(&self.path(), args)
    }

    fn files(&self) -> BTreeSet<String> {
        let files = self.git(&["ls-tree", "-r", "--name-only", "main"]);
        files.lines().map(str::to_owned).collect()
    }

    fn commits(&self) -> usize {
        self.git(&["rev-list", "main"]).lines().count()
    }

    /// The logs and every version of a file that they mention are there.
    fn assert_complete(&self, host: &Host, name: &str) {
        let files = self.files();
        let reachable = self.git(&["rev-list", "--objects", "main"]);
        for records in host.logs() {
            let id = &records[0].id.session;
            let end = format!("/{id}.jsonl");
            let start = format!("{name}/logs/");
            let place = files
                .iter()
                .find(|file| file.starts_with(&start) && file.ends_with(&end))
                .unwrap_or_else(|| panic!("the log {id} is missing"));
            let text = self.git(&["show", &format!("main:{place}")]);
            let sent: Vec<Record> = text
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            assert_eq!(sent, records);
            for blob in records.iter().flat_map(blobs) {
                assert!(reachable.contains(&blob), "{blob} is missing");
            }
        }
    }
}

fn blobs(record: &Record) -> Vec<String> {
    match &record.details {
        Details::File(file) => [&file.before, &file.after]
            .into_iter()
            .flatten()
            .filter_map(|state| state.blob.clone())
            .collect(),
        Details::Output(output) => vec![output.blob.clone()],
        _ => Vec::new(),
    }
}

fn git(place: &Path, args: &[&str]) -> String {
    let output = Command::new("git").arg("-C").arg(place).args(args).output();
    let output = output.unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        text(&output.stderr)
    );
    text(&output.stdout)
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn trops(host: &Host, args: &[&str]) -> Output {
    host.command(TROPS).args(args).output().unwrap()
}

#[track_caller]
fn sync(host: &Host) -> String {
    let output = trops(host, &["sync"]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    text(&output.stdout)
}

/// Where the files of the home directory are below `files/`.
fn home(host: &Host) -> String {
    // The shell follows links, such as /var on macOS.
    let home = host.home.path().canonicalize().unwrap();
    home.strip_prefix("/").unwrap().display().to_string()
}

fn repo(host: &Host, args: &[&str]) -> String {
    git(&host.dir().join("repo"), args)
}

#[test]
fn two_hosts_exchange_everything() {
    let shared = Shared::new();
    let (one, two) = (
        Host::named("host1", &shared.path()),
        Host::named("host2", &shared.path()),
    );
    one.shell(
        "zsh",
        "trops on\necho a > f\necho b > f\ntrops capture -- echo out",
    );
    two.shell("zsh", "trops on\necho c > f");

    assert_contains(&sync(&one), "Received: 0 records\n");
    let out = sync(&two);
    let count = one.logs()[0].len();
    assert_contains(&out, &format!("Received: {count} records from host1\n"));
    assert_contains(
        &out,
        &format!("Sent:     {} records\n", two.logs()[0].len()),
    );
    assert_contains(&sync(&one), "from host2\n");
    // Now there is nothing new.
    let count = two.logs()[0].len();
    assert_eq!(
        sync(&one),
        format!(
            "Sent:     0 records\nReceived: 0 records\n          {count} records from host2 already here\n"
        )
    );

    shared.assert_complete(&one, "host1");
    shared.assert_complete(&two, "host2");
    let head = shared.git(&["rev-parse", "main"]);
    for host in [&one, &two] {
        assert_eq!(repo(host, &["rev-parse", "HEAD"]), head);
        assert_eq!(repo(host, &["status", "--porcelain"]), "");
    }
    // The content of the other host can be read here.
    let home = home(&one);
    let file = format!("HEAD:host1/files/{home}/f");
    assert_eq!(repo(&two, &["show", &file]), "b\n");
    assert!(!two.dir().join("repo/host1").exists());
}

/// Both have commits that the other does not know, again and again.
#[test]
fn no_commit_is_lost_or_joined() {
    let shared = Shared::new();
    let hosts = ["host1", "host2", "host3"].map(|name| Host::named(name, &shared.path()));
    for round in 0..3 {
        for host in &hosts {
            let edits: String = (0..4).map(|n| format!("echo {round}{n} > f\n")).collect();
            host.shell("bash", &format!("trops on\n{edits}"));
        }
        std::thread::scope(|scope| {
            for host in &hosts {
                scope.spawn(|| sync(host));
            }
        });
    }
    for (host, name) in hosts.iter().zip(["host1", "host2", "host3"]) {
        shared.assert_complete(host, name);
        let log = ["log", "--format=%s", "main", "--", name];
        let messages = shared.git(&log);
        // Every version has a commit of its own.
        let files = messages.lines().filter(|line| line.ends_with("/f"));
        assert_eq!(files.count(), 12, "{messages}");
        assert_eq!(
            messages
                .lines()
                .filter(|line| *line == "Record the logs")
                .count(),
            3
        );
        let authors = shared.git(&["log", "--format=%ae", "main", "--", name]);
        assert!(
            authors.lines().all(|author| author.ends_with(name)),
            "{authors}"
        );
    }
    assert_eq!(shared.git(&["log", "--merges", "--format=%H", "main"]), "");
}

/// A shared repository may not find a commit that it has just named.
#[test]
fn a_fetch_is_tried_again() {
    let shared = Shared::new();
    let host = Host::named("host1", &shared.path());
    host.shell("bash", "trops on\necho 1 >f");
    let place = TempDir::new().unwrap();
    let calls = place.path().join("calls");
    let path = place.path().join("git");
    let old = std::env::var("PATH").unwrap();
    let script = format!(
        "#!/bin/sh\nPATH='{old}'\nif [ \"$3\" = fetch ]; then echo >>'{calls}'\n\
         if [ $(wc -l <'{calls}') -le $FAIL ]; then\n\
         echo \"fatal: remote error: upload-pack: not our ref 1234\" >&2; exit 128; fi; fi\n\
         exec git \"$@\"\n",
        calls = calls.display()
    );
    fs::write(&path, script).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    let sync = |failures: &str| {
        let _ = fs::remove_file(&calls);
        let mut sync = host.command(TROPS);
        sync.arg("sync").env("FAIL", failures);
        sync.env("PATH", format!("{}:{old}", place.path().display()));
        let output = sync.output().unwrap();
        let count = fs::read_to_string(&calls).unwrap().lines().count();
        (output.status.success(), count, text(&output.stderr))
    };
    let (is_success, count, error) = sync("9");
    assert_eq!((is_success, count), (false, 4), "{error}");
    assert_contains(&error, "not our ref");
    let (is_success, count, error) = sync("3");
    assert_eq!((is_success, count), (true, 4), "{error}");
    shared.assert_complete(&host, "host1");
}

#[test]
fn recording_goes_on_during_a_sync() {
    let shared = Shared::new();
    let (one, two) = (
        Host::named("host1", &shared.path()),
        Host::named("host2", &shared.path()),
    );
    std::thread::scope(|scope| {
        for host in [&one, &two] {
            for shell in 0..2 {
                scope.spawn(move || {
                    let edits: String = (0..8).map(|n| format!("echo {n} > f{shell}\n")).collect();
                    let run = host.shell("bash", &format!("trops on\n{edits}"));
                    assert!(!run.err.contains("trops:"), "{}", run.err);
                });
            }
            scope.spawn(move || (0..5).for_each(|_| drop(sync(host))));
        }
    });
    for (host, name) in [(&one, "host1"), (&two, "host2")] {
        sync(host);
        shared.assert_complete(host, name);
        let changes = host
            .logs()
            .iter()
            .flatten()
            .map(|r| blobs(r).len().min(1))
            .sum::<usize>();
        assert_eq!(changes, 16);
        assert_eq!(repo(host, &["status", "--porcelain"]), "");
    }
}

/// Older versions could leave it like this when they were stopped.
#[test]
fn an_incomplete_list_of_folders_is_repaired() {
    let shared = Shared::new();
    let two = Host::named("host2", &shared.path());
    two.shell("bash", "trops on\necho 1 > f");
    sync(&two);
    let one = Host::named("host1", &shared.path());
    one.shell("bash", "trops on\necho 1 > f");
    sync(&one);
    let list = one.dir().join("repo/.git/info/sparse-checkout");
    assert_eq!(fs::read_to_string(&list).unwrap(), "/host1/\n");

    for (index, broken) in ["", "/ho", "/host3/\n"].iter().enumerate() {
        fs::write(&list, broken).unwrap();
        let run = one.shell("bash", &format!("trops on\necho x{index} > f"));
        assert!(!run.err.contains("trops:"), "{}", run.err);
        let repaired = fs::read_to_string(&list).unwrap();
        assert!(repaired.lines().any(|line| line == "/host1/"), "{repaired}");
        sync(&one);
        shared.assert_complete(&one, "host1");
        shared.assert_complete(&two, "host2");
        assert_eq!(repo(&one, &["status", "--porcelain"]), "");
        assert!(!one.dir().join("repo/host2").exists());
    }
}

#[test]
fn an_interrupted_sync_can_be_run_again() {
    let shared = Shared::new();
    let (one, two) = (
        Host::named("host1", &shared.path()),
        Host::named("host2", &shared.path()),
    );
    for round in 0..8 {
        for host in [&one, &two] {
            host.shell(
                "bash",
                &format!("trops on\necho {round} > f\necho x{round} > g"),
            );
        }
        sync(&two);
        // Stopped at a different moment each time.
        let mut child = one.command(TROPS).arg("sync").spawn().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(round * 25));
        child.kill().unwrap();
        child.wait().unwrap();
    }
    one.shell("bash", "trops on\necho end > f");
    sync(&one);
    sync(&two);
    shared.assert_complete(&one, "host1");
    shared.assert_complete(&two, "host2");
    assert_eq!(repo(&one, &["status", "--porcelain"]), "");
}

/// The files are in place, but the branch was not moved yet.
#[test]
fn stopped_just_before_the_branch_moves() {
    let shared = Shared::new();
    let (one, two) = (
        Host::named("host1", &shared.path()),
        Host::named("host2", &shared.path()),
    );
    one.shell("bash", "trops on\necho 1 > f");
    two.shell("bash", "trops on\necho 1 > f");
    sync(&two);
    let old = repo(&one, &["rev-parse", "HEAD"]);
    let hook = shared.path().join("hooks/pre-receive");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!trops(&one, &["sync"]).status.success());
    assert_ne!(repo(&one, &["rev-parse", "HEAD"]), old);
    fs::remove_file(&hook).unwrap();
    repo(&one, &["update-ref", "refs/heads/main", old.trim()]);
    two.shell("bash", "trops on\necho 2 > f\necho 3 > new");
    sync(&two);
    let files = shared.files();

    one.shell("bash", "trops on\necho 2 > f");
    sync(&one);

    let now = shared.files();
    assert!(files.is_subset(&now));
    shared.assert_complete(&one, "host1");
    shared.assert_complete(&two, "host2");
    let home = home(&two);
    let file = format!("main:host2/files/{home}/f");
    assert_eq!(shared.git(&["show", &file]), "2\n");
}

#[test]
fn a_shared_repository_that_was_lost_is_filled_again() {
    let shared = Shared::new();
    let (one, two) = (
        Host::named("host1", &shared.path()),
        Host::named("host2", &shared.path()),
    );
    for host in [&one, &two, &one] {
        host.shell("bash", "trops on\necho 1 > f");
        sync(host);
    }
    let commits = shared.commits();
    fs::remove_dir_all(shared.path()).unwrap();
    assert!(!trops(&one, &["sync"]).status.success());
    shared.create();
    sync(&two);
    sync(&one);
    assert_eq!(shared.commits(), commits);
    shared.assert_complete(&one, "host1");
    shared.assert_complete(&two, "host2");
}

/// Names that this computer cannot use must not stop the sync.
#[test]
fn files_of_others_with_odd_names() {
    let shared = Shared::new();
    let one = Host::named("host1", &shared.path());
    sync(&one);
    // As another system would have pushed them.
    let blob = git(
        &one.dir().join("repo"),
        &["rev-parse", "HEAD:host1/root.json"],
    );
    let mut script = b"commit refs/heads/main\ncommitter u <u@host2> 0 +0000\ndata 0\n".to_vec();
    script.extend(b"from refs/heads/main^0\n");
    for name in [
        "root.json",
        "files/a/Name",
        "files/a/name",
        "files/\\377",
        "files/con",
    ] {
        script.extend(format!("M 100644 {} \"host2/{name}\"\n", blob.trim()).bytes());
    }
    let input = shared.place.path().join("script");
    fs::write(&input, script).unwrap();
    let status = Command::new("git")
        .arg("-C")
        .arg(shared.path())
        .args(["fast-import", "--quiet"])
        .stdin(fs::File::open(input).unwrap())
        .status();
    assert!(status.unwrap().success());
    let others = shared.git(&["rev-parse", "main:host2"]);

    one.shell("bash", "trops on\necho 1 > f");
    sync(&one);
    one.shell("bash", "trops on\necho 2 > f");
    one.setup(&["--workspace", "work"]);
    sync(&one);

    assert_eq!(shared.git(&["rev-parse", "main:host2"]), others);
    assert!(shared.files().contains("host1+work/root.json"));
    assert_eq!(repo(&one, &["status", "--porcelain"]), "");
    shared.assert_complete(&one, "host1");
}

#[test]
fn a_repository_with_other_things_is_refused() {
    let shared = Shared::new();
    let work = shared.place.path().join("work");
    git(shared.place.path(), &["clone", "-q", "shared.git", "work"]);
    let commit = |file: &str| {
        fs::create_dir_all(work.join(file).parent().unwrap()).unwrap();
        fs::write(work.join(file), "x").unwrap();
        git(&work, &["add", "."]);
        let name = ["-c", "user.name=u", "-c", "user.email=u@host1"];
        git(&work, &[&name[..], &["commit", "-qm", "x"]].concat());
        git(&work, &["push", "-q", "origin", "HEAD:main"]);
    };
    let one = Host::named("host1", &shared.path());
    // Some services create this file.
    commit("README.md");
    sync(&one);
    git(&work, &["pull", "-q", "--rebase", "origin", "main"]);
    commit("src/main.rs");
    let before = shared.git(&["rev-parse", "main"]);

    one.shell("bash", "trops on\necho 1 > f");
    let output = trops(&one, &["sync"]);

    assert!(!output.status.success());
    assert_contains(&text(&output.stderr), "holds other things, such as src/");
    assert_eq!(shared.git(&["rev-parse", "main"]), before);
}

#[test]
fn status_shows_the_sync() {
    let shared = Shared::new();
    let alone = Host::new();
    let out = text(&trops(&alone, &["status"]).stdout);
    assert_contains(&out, "Shared:    no, only on this host\n");
    let output = trops(&alone, &["sync"]);
    assert_contains(&text(&output.stderr), "Run: trops setup --remote <url>");

    let one = Host::named("host1", &shared.path());
    one.shell("bash", "trops on\necho 1 > f");
    let count = one.logs()[0].len();
    let status = || text(&trops(&one, &["status"]).stdout);
    assert_contains(
        &status(),
        &format!("Shared:    {}\n", shared.path().display()),
    );
    assert_contains(
        &status(),
        &format!("Sync:      manual, never, {count} records to send\n"),
    );
    sync(&one);
    assert_contains(&status(), "Sync:      manual, last 20");
    assert_contains(&status(), ", nothing to send\n");
    assert!(!status().contains("Failed:"), "{}", status());

    let away = shared.place.path().join("away.git");
    fs::rename(shared.path(), &away).unwrap();
    assert!(!trops(&one, &["sync"]).status.success());
    assert_contains(&status(), "Failed:    git fetch failed: ");
    fs::rename(&away, shared.path()).unwrap();
    sync(&one);
    assert!(!status().contains("Failed:"), "{}", status());

    // A password in the address is not shown.
    one.setup(&["--remote", "https://user1:hunter2@host9.invalid/r.git"]);
    assert_contains(&status(), "https://user1:[masked]@host9.invalid/r.git");
    let output = trops(&one, &["sync"]);
    assert!(!output.status.success());
    assert!(!text(&output.stderr).contains("hunter2"));
    assert!(!status().contains("hunter2"), "{}", status());
}

/// Like `Host::named`, but setup is left to the test.
fn unprepared(name: &str) -> Host {
    let host = Host {
        home: TempDir::new().unwrap(),
    };
    fs::create_dir(host.dir()).unwrap();
    host.keep_temporary_content();
    let config = trops::config::Config::new_file(&name.parse().unwrap());
    fs::write(host.dir().join("config.toml"), config).unwrap();
    host
}

#[test]
fn setup_refuses_the_name_of_another_machine() {
    let shared = Shared::new();
    let address = shared.path();
    let address = address.to_str().unwrap();
    let one = Host::named("host1", &shared.path());
    one.shell("bash", "trops on\necho 1 > f");
    sync(&one);

    let two = unprepared("host1");
    for args in [&["setup", "--remote", address][..], &["setup"]] {
        let output = trops(&two, args);
        assert!(!output.status.success());
        let message = text(&output.stderr);
        assert_contains(&message, "host1 is already used in the shared repository");
        assert_contains(&message, "trops setup --workspace <name>");
        assert!(!two.dir().join("repo/host1").exists());
    }
    two.setup(&["--workspace", "lab"]);
    two.shell("bash", "trops on lab\necho 2 > f");
    assert!(trops(&two, &["sync", "--yes"]).status.success());
    shared.assert_complete(&one, "host1");
    shared.assert_complete(&two, "host1+lab");

    // The first one is not disturbed, and can run its setup again.
    one.setup(&["--remote", address]);
    one.shell("bash", "trops on\necho 3 > f");
    one.setup(&[]);
    sync(&one);
    one.setup(&[]);
    shared.assert_complete(&one, "host1");
}

#[test]
fn two_machines_set_up_at_the_same_moment() {
    let shared = Shared::new();
    let one = Host::named("host1", &shared.path());
    let two = Host::named("host1", &shared.path());
    for host in [&one, &two] {
        host.shell("bash", "trops on\necho 1 > f\necho 2 > f");
    }
    sync(&one);
    let files = shared.files();
    let theirs = shared.git(&["rev-parse", "main:host1"]);

    let output = trops(&two, &["sync"]);
    assert!(!output.status.success());
    assert_contains(
        &text(&output.stderr),
        "Nothing was sent. Choose a workspace",
    );
    assert_eq!(shared.files(), files);

    two.setup(&["--workspace", "lab"]);
    two.shell("bash", "trops on lab\necho 3 > f");
    let old = two.logs().into_iter().find(|log| {
        log.iter().all(
            |r| !matches!(&r.details, Details::Session(session) if session.workspace.is_some()),
        )
    });
    let output = trops(&two, &["sync"]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_contains(&text(&output.stderr), "host1 was not sent");
    assert_eq!(shared.git(&["rev-parse", "main:host1"]), theirs);
    assert!(shared.files().contains("host1+lab/root.json"));

    // What was recorded before can still be read here.
    repo(&two, &["reflog", "expire", "--expire=now", "--all"]);
    repo(&two, &["gc", "-q", "--prune=now"]);
    let old = old.unwrap();
    for blob in old.iter().flat_map(blobs) {
        repo(&two, &["cat-file", "-e", &blob]);
    }
    let change = old
        .iter()
        .rfind(|record| !blobs(record).is_empty())
        .unwrap();
    let show = trops(&two, &["show", &change.id.to_string()]);
    assert_contains(&text(&show.stdout), "+2");

    // The old name cannot be used by accident.
    let run = two.shell("bash", "trops on");
    assert_contains(&run.err, "host1 is not set up yet");
    assert!(!trops(&two, &["setup"]).status.success());
    // From now on, there is nothing to say.
    two.shell("bash", "trops on lab\necho 4 > f");
    let output = trops(&two, &["sync"]);
    assert_eq!(text(&output.stderr), "");
    assert_contains(&text(&trops(&two, &["status"]).stdout), "nothing to send");
    assert_eq!(repo(&two, &["status", "--porcelain"]), "");
    sync(&one);
    shared.assert_complete(&one, "host1");
}

#[test]
fn setup_works_without_the_network() {
    let one = unprepared("host1");
    let output = trops(&one, &["setup", "--remote", "/nowhere/shared.git"]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_contains(&text(&output.stderr), "The first trops sync will");
    one.shell("bash", "trops on\necho 1 > f");
    let shared = Shared::new();
    one.setup(&["--remote", shared.path().to_str().unwrap(), "--yes"]);
    sync(&one);
    shared.assert_complete(&one, "host1");
}

/// Turns on the sync at `trops log`, and that after commands. The latter runs
/// at most once in this many seconds.
fn sync_by_itself(host: &Host, seconds: u32) {
    let path = host.dir().join("config.toml");
    let config = fs::read_to_string(&path).unwrap();
    let config = config.replace("automatic = false", "automatic = true");
    let changed = config.replace("# seconds = 300", &format!("seconds = {seconds}"));
    fs::write(&path, changed).unwrap();
}

/// Waits for a sync in the background.
fn wait_until(what: &str, is_done: impl Fn() -> bool) {
    for _ in 0..600 {
        if is_done() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("this did not happen: {what}");
}

fn log(host: &Host) -> Duration {
    let start = Instant::now();
    let output = trops(host, &["log"]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_contains(&text(&output.stdout), "echo 1 > f");
    start.elapsed()
}

#[test]
fn the_log_syncs_by_itself() {
    let shared = Shared::new();
    let (one, two) = (
        Host::named("host1", &shared.path()),
        Host::named("host2", &shared.path()),
    );
    let has = |host: &Host, name: &str| {
        let names = repo(host, &["ls-tree", "--name-only", "HEAD"]);
        names.lines().any(|line| line == name)
    };
    for host in [&one, &two] {
        host.shell("bash", "trops on\necho 1 > f");
    }
    for host in [&one, &two] {
        sync_by_itself(host, 300);
    }
    log(&one);
    wait_until("host1 is sent", || {
        shared.git(&["for-each-ref"]).contains("main") && shared.files().contains("host1/root.json")
    });
    log(&two);
    wait_until("host2 has the records of host1", || has(&two, "host1"));
    wait_until("host2 is sent", || {
        shared.files().contains("host2/root.json")
    });
    log(&one);
    wait_until("host1 has the records of host2", || has(&one, "host2"));
}

/// With the usual settings for a server, this would take five minutes.
#[test]
fn a_shared_folder_gets_new_records_soon() {
    let shared = Shared::new();
    let one = Host::named("host1", &shared.path());
    let path = one.dir().join("config.toml");
    let config = fs::read_to_string(&path).unwrap();
    fs::write(
        &path,
        config.replace("automatic = false", "automatic = true"),
    )
    .unwrap();
    for number in [1, 2] {
        one.shell("bash", &format!("trops on\necho {number} > f{number}"));
        wait_until("the record is sent", || {
            shared.git(&["for-each-ref"]).contains("main")
                && shared
                    .files()
                    .contains(&format!("host1/files/{}/f{number}", home(&one)))
        });
    }
}

#[test]
fn the_automatic_sync_can_be_turned_off() {
    let shared = Shared::new();
    let one = Host::named("host1", &shared.path());
    one.shell("bash", "trops on\necho 1 > f");
    log(&one);
    std::thread::sleep(Duration::from_millis(1500));
    assert!(!one.dir().join("state/sync.json").exists());
    sync(&one);
}

/// A server that takes the connection, and then says nothing.
#[test]
fn a_silent_server_does_not_hold_up_the_log() {
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let shared = Shared::new();
    let one = Host::named("host1", &shared.path());
    one.shell("bash", "trops on\necho 1 > f");
    let address = format!("git://{}/r.git", server.local_addr().unwrap());
    repo(&one, &["config", "remote.origin.url", &address]);
    sync_by_itself(&one, 300);

    let time = log(&one);
    assert!(time < Duration::from_secs(8), "{time:?}");
    // The first one is still waiting, and a second one does not join it.
    let time = log(&one);
    assert!(time < Duration::from_secs(8), "{time:?}");
    let run = one.shell("bash", "trops on\necho 1 > f\ntrops log");
    assert_contains(&run.out, "echo 1 > f");

    // Gone, so the sync ends with an error.
    drop(server);
    let status = || text(&trops(&one, &["status"]).stdout);
    wait_until("the failure is shown", || status().contains("Failed:"));

    // The next one works again.
    repo(
        &one,
        &[
            "config",
            "remote.origin.url",
            shared.path().to_str().unwrap(),
        ],
    );
    log(&one);
    wait_until("it was tried again", || !status().contains("Failed:"));
    shared.assert_complete(&one, "host1");
}

#[test]
fn commands_are_sent_without_the_log() {
    let shared = Shared::new();
    for (index, shell) in common::SHELLS.iter().enumerate() {
        let name = format!("host{index}");
        let one = Host::named(&name, &shared.path());
        sync_by_itself(&one, 3);
        let is_complete = || {
            let status = text(&trops(&one, &["status"]).stdout);
            status.contains(", nothing to send")
        };
        let start = Instant::now();
        // The last one is sent after the pause, although no other command
        // follows.
        one.shell(
            shell,
            "trops on\necho 1 > f\necho 2 > f\nsleep 1\necho 3 > f",
        );
        wait_until("all is sent", is_complete);
        shared.assert_complete(&one, &name);
        let sent = shared.git(&["log", "--format=%s", "main", "--", &name]);
        let syncs = sent.lines().filter(|line| *line == "Record the logs");
        // Not one for each command, however long all of this took.
        let most = 1 + start.elapsed().as_secs() as usize / 3;
        assert!(syncs.count() <= most, "{most}: {sent}");

        // The work of an AI is recorded without a shell.
        let output = trops(
            &one,
            &[
                "on",
                "--by",
                "ai",
                "--tool",
                "some-agent",
                "--print-session",
            ],
        );
        let id = text(&output.stdout);
        let args = ["record-command", "--exit", "0", "--", "make"];
        let output = one
            .command(TROPS)
            .env("TROPS_SESSION", id.trim())
            .args(args)
            .output();
        let output = output.unwrap();
        assert!(output.status.success(), "{}", text(&output.stderr));
        wait_until("the work of the AI is sent", is_complete);
        shared.assert_complete(&one, &name);
    }
}

/// The prompt comes back at once, also if the server says nothing.
#[test]
fn a_silent_server_does_not_hold_up_the_prompt() {
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let shared = Shared::new();
    let one = Host::named("host1", &shared.path());
    let address = format!("git://{}/r.git", server.local_addr().unwrap());
    // Git goes there for the address that records may be sent to.
    let name = format!("url.{address}.insteadOf");
    repo(&one, &["config", &name, shared.path().to_str().unwrap()]);
    sync_by_itself(&one, 0);

    let start = Instant::now();
    let run = one.shell("bash", "trops on\necho 1 > f\necho 2 > f\necho 3 > f");
    let time = start.elapsed();
    assert!(time < Duration::from_secs(20), "{time:?}");
    assert!(!run.err.contains("trops:"), "{}", run.err);
    let logs = one.logs();
    let is_command = |record: &&Record| matches!(record.details, Details::Command(_));
    assert_eq!(logs[0].iter().filter(is_command).count(), 3);
    drop(server);
}

#[test]
fn records_that_setup_has_fetched_count_as_received() {
    let shared = Shared::new();
    let one = Host::named("host1", &shared.path());
    one.shell("bash", "trops on\necho 1 > f");
    sync(&one);
    let two = Host::named("host2", &shared.path());
    let count = one.logs()[0].len();
    let out = sync(&two);
    assert_contains(&out, &format!("Received: {count} records from host1\n"));
}

/// The main promise: one tag brings together work from different hosts.
#[test]
fn one_tag_finds_the_work_of_two_hosts() {
    let shared = Shared::new();
    // The same path on both, such as /etc/hosts.
    let place = TempDir::new().unwrap();
    let etc = place.path().canonicalize().unwrap();
    let path = etc.join("hosts");
    let path = path.to_str().unwrap();
    let names = ["host1", "host2"];
    let hosts = names.map(|name| Host::named(name, &shared.path()));
    for (host, name) in hosts.iter().zip(names) {
        // Each host has a file of its own there.
        fs::write(path, format!("127.0.0.1 {name}\n")).unwrap();
        host.shell(
            "bash",
            &format!("trops on\ntrops tag app#12\necho '10.0.0.1 {name}' >> {path}\ntrops tag other\necho x > f\ntrops tag app#12\ntrops capture -- echo out-{name}"),
        );
    }
    hosts.iter().chain(&hosts).for_each(|host| drop(sync(host)));

    let id = |host: &Host, part: &str| {
        let logs = host.logs();
        let found = logs[0].iter().find(|record| {
            matches!(&record.details, Details::Command(command) if command.command.contains(part))
        });
        found.unwrap().id.to_string()
    };
    for (here, there, name) in [(0, 1, "host2"), (1, 0, "host1")] {
        let host = &hosts[here];
        let run = |args: &[&str]| {
            let output = trops(host, args);
            assert!(output.status.success(), "{}", text(&output.stderr));
            text(&output.stdout)
        };
        let table = run(&["log", "--tag", "app#12"]);
        assert_contains(&table, "HOST");
        let rows: Vec<&str> = table.lines().filter(|line| line.contains(path)).collect();
        assert_eq!(rows.len(), 2, "{table}");
        assert!(
            rows[0].contains("host1") && rows[1].contains("host2"),
            "{table}"
        );
        assert!(!table.contains("echo x"), "{table}");
        // The same for whoever has set the tag.
        let session = host.logs()[0][0].id.session.to_string();
        let log = host
            .command(TROPS)
            .arg("log")
            .env("TROPS_SESSION", session)
            .output();
        assert_eq!(text(&log.unwrap().stdout), table);
        let only = run(&["log", "--host", name]);
        assert!(!only.contains(&id(host, path)), "{only}");
        // All rows are from there, and the table says so.
        assert_contains(only.lines().next().unwrap(), "HOST");
        let only = run(&["log", "--host", name, "--markdown"]);
        assert_contains(only.lines().next().unwrap(), "| Host |");
        assert_contains(&only, "echo x");
        let mine = run(&["log", "--host", names[here]]);
        assert!(!mine.contains("HOST"), "{mine}");

        // What the other host changed, and what its command printed.
        let show = run(&["show", &id(&hosts[there], path)]);
        assert_contains(&show, &format!(" 127.0.0.1 {name}\n+10.0.0.1 {name}\n"));
        assert_contains(&show, name);
        let show = run(&["show", &id(&hosts[there], "capture"), "--output"]);
        assert_contains(&show, &format!("out-{name}"));

        // The work of this host stays apart.
        let own = run(&["log"]);
        assert!(!own.contains("HOST") && !own.contains(name), "{own}");
        let history = run(&["log", path]);
        assert_eq!(history.matches("modified").count(), 1, "{history}");
        let files = run(&["files"]);
        assert_eq!(files.matches(path).count(), 1, "{files}");
    }
}

#[test]
fn a_record_of_another_host_can_be_tagged() {
    let shared = Shared::new();
    let [one, two] = ["host1", "host2"].map(|name| Host::named(name, &shared.path()));
    one.shell("bash", "trops on\necho 1 > f");
    sync(&one);
    sync(&two);
    let id = one.logs()[0][1].id.to_string();
    let output = trops(&two, &["tag", "--id", &id, "app#12"]);
    assert_contains(&text(&output.stderr), "is from another host");
    let run = two.shell("bash", &format!("trops on\ntrops tag --id {id} app#12"));
    assert!(!run.err.contains("trops:"), "{}", run.err);
    sync(&two);
    sync(&one);
    // Also on the host where the work was done.
    for host in [&one, &two] {
        let table = text(&trops(host, &["log", "--tag", "app#12"]).stdout);
        assert_contains(&table, "echo 1 > f");
    }

    // The clocks of the hosts do not matter for what is removed.
    let session = id.split_once('-').unwrap().0;
    let run = two.shell(
        "bash",
        &format!("trops on\ntrops tag --id {session} --remove app#12"),
    );
    assert_contains(&run.out, &format!("Removed app#12 from session {session}"));
    sync(&two);
    sync(&one);
    for host in [&one, &two] {
        let output = trops(host, &["log", "--tag", "app#12"]);
        assert_eq!(text(&output.stdout), "");
        assert_contains(&text(&output.stderr), "Nothing to show.");
    }
}

/// An AI goes on with the work of another host.
#[test]
fn unread_work_of_another_host() {
    let shared = Shared::new();
    let [one, two] = ["host1", "host2"].map(|name| Host::named(name, &shared.path()));
    let id = trops(
        &two,
        &[
            "on",
            "--by",
            "ai",
            "--tool",
            "some-agent",
            "--print-session",
        ],
    );
    let id = text(&id.stdout);
    let unread = || {
        let mut command = two.command(TROPS);
        command.env("TROPS_SESSION", id.trim());
        let output = command
            .args(["log", "--unread", "--tag", "app#12"])
            .output();
        text(&output.unwrap().stdout)
    };
    for number in ["1", "2"] {
        one.shell(
            "bash",
            &format!("trops on\ntrops tag app#12\necho {number} > f"),
        );
        sync(&one);
        assert_eq!(unread(), "");
        sync(&two);
        assert_contains(&unread(), &format!("echo {number} > f"));
    }
    assert_eq!(unread(), "");
}

/// To set up one host like another one.
#[test]
fn files_of_another_host() {
    let shared = Shared::new();
    // The same paths on both, such as below /etc.
    let place = TempDir::new().unwrap();
    let etc = place.path().canonicalize().unwrap();
    let path = |name: &str| etc.join(name).to_str().unwrap().to_owned();
    let [conf, gone, only, key] = ["conf", "gone", "sub/only", ".netrc"].map(path);
    let [one, two] = ["host1", "host2"].map(|name| Host::named(name, &shared.path()));

    fs::create_dir(etc.join("sub")).unwrap();
    fs::write(&conf, "a\n").unwrap();
    two.shell(
        "bash",
        &format!("trops on\necho two >> {conf}\necho x > {gone}\nrm {gone}\necho y > {only}\necho z > {key}"),
    );
    // This is how it is on the first host.
    fs::remove_dir_all(etc.join("sub")).unwrap();
    fs::write(&conf, "a\n").unwrap();
    one.shell("bash", &format!("trops on\necho one >> {conf}"));
    sync(&two);
    sync(&one);

    let run = |args: &[&str]| {
        let output = trops(&one, args);
        assert!(output.status.success(), "{args:?} {}", text(&output.stderr));
        (text(&output.stdout), text(&output.stderr))
    };
    let fails = |args: &[&str]| {
        let output = trops(&one, args);
        assert!(!output.status.success(), "{args:?}");
        text(&output.stderr)
    };

    // The list, all of it and for a directory that is not here.
    let (files, said) = run(&["files", "--host", "host2"]);
    assert_eq!(files.lines().count(), 4, "{files}");
    assert_contains(&said, "One file is not shown (deleted).");
    let (files, _) = run(&["files", "--host", "host2", "-a"]);
    assert_eq!(files.lines().count(), 5, "{files}");
    assert_contains(&files, &format!("{gone} (deleted)"));
    assert_contains(&files, &format!("{key} (secret)"));
    assert!(!files.contains("Records of"), "{files}");
    let (files, _) = run(&["files", "--host", "host2", &path("sub")]);
    assert_eq!(files.lines().count(), 2, "{files}");
    assert_contains(&files, &only);
    let here = one
        .command(TROPS)
        .args(["files", "--host", "host2", "."])
        .current_dir(&etc)
        .output();
    assert_eq!(text(&here.unwrap().stdout).lines().count(), 4);
    let (json, _) = run(&["files", "--host", "host2", "--json", &conf]);
    assert_contains(&json, r#""host":"host2""#);
    // Without the option, there is only this host.
    let (own, _) = run(&["files", "--json"]);
    assert_eq!(own.lines().count(), 1, "{own}");
    assert!(!own.contains("host"), "{own}");

    let (history, _) = run(&["log", &conf, "--host", "host2", "--diff"]);
    assert_contains(&history, "echo two");
    assert_contains(&history, "+two\n");
    assert!(!history.contains("echo one"), "{history}");

    let (diff, notes) = run(&["diff", &conf, "--host", "host2"]);
    assert_contains(&diff, " a\n-two\n+one\n");
    assert_contains(&diff, &format!("--- {conf} (host2, recorded 20"));
    assert_contains(&diff, &format!("+++ {conf} (here, now)"));
    assert_contains(&notes, "The file can be different there by now.");
    fs::write(&conf, "a\ntwo\n").unwrap();
    let (diff, _) = run(&["diff", &conf, "--host", "host2"]);
    assert_contains(&diff, "is the same here as on host2, recorded 20");
    let (diff, _) = run(&["diff", &only, "--host", "host2"]);
    assert_contains(&diff, "(not here)");
    assert_contains(&diff, "-y\n");
    let (diff, _) = run(&["diff", &gone, "--host", "host2"]);
    assert_contains(&diff, "is not here, and was deleted on host2");
    fs::write(&gone, "back\n").unwrap();
    let (diff, _) = run(&["diff", &gone, "--host", "host2"]);
    assert_contains(&diff, "(host2, deleted 20");
    assert_contains(&diff, "+back\n");

    // What is in a version, from there and not from here.
    let (content, notes) = run(&["show", &conf, "--host", "host2"]);
    assert_eq!(content, "a\ntwo\n");
    assert_contains(&notes, " of host2, recorded 20");
    let (content, notes) = run(&["show", &conf, "7898192", "--host", "host2"]);
    assert_eq!((content.as_str(), notes.as_str()), ("a\n", ""));
    let (content, notes) = run(&["show", &gone, "--host", "host2"]);
    assert_eq!(content, "x\n");
    assert_contains(&notes, "The file was deleted on host2 on 20");
    let error = fails(&["show", &conf, "0000", "--host", "host2"]);
    assert_contains(&error, "there is no version 0000 of ");
    assert_contains(&error, &format!("trops log {conf} --host host2"));
    let error = fails(&["show", "2", "--host", "host2"]);
    assert_contains(&error, "--host is only for a file");

    for command in ["diff", "show"] {
        let error = fails(&[command, &key, "--host", "host2"]);
        assert_contains(&error, "recorded on host2 without its content, because it");
    }
    for args in [["diff", "/never"], ["log", "/never"], ["show", "/never"]] {
        let error = fails(&[args[0], args[1], "--host", "host2"]);
        assert_contains(&error, "/never was never recorded on host2");
    }
    for args in [
        &["files"] as &[&str],
        &["log", &conf],
        &["diff", &conf],
        &["show", &conf],
    ] {
        let error = fails(&[args, &["--host", "host3"]].concat());
        assert_contains(&error, "no records of host3. Known here: host1, host2");
    }
    fails(&["diff", &conf, "f719efd", "--host", "host2"]);

    // What is known here is enough.
    fs::rename(shared.path(), place.path().join("moved")).unwrap();
    run(&["files", "--host", "host2"]);
    run(&["diff", &conf, "--host", "host2"]);
}

#[test]
fn files_of_another_host_with_workspaces() {
    let shared = Shared::new();
    let place = TempDir::new().unwrap();
    let conf = place.path().canonicalize().unwrap().join("conf");
    let conf = conf.to_str().unwrap();
    let [one, two] = ["host1", "host2"].map(|name| Host::named(name, &shared.path()));
    two.setup(&["--workspace", "lab"]);
    two.shell("bash", &format!("trops on\necho plain > {conf}"));
    two.shell("bash", &format!("trops on lab\necho lab > {conf}"));
    sync(&two);
    sync(&one);
    fs::write(conf, "here\n").unwrap();

    let run = |args: &[&str]| {
        let output = trops(&one, args);
        assert!(output.status.success(), "{args:?} {}", text(&output.stderr));
        text(&output.stdout) + &text(&output.stderr)
    };
    for args in [&["files"] as &[&str], &["log", conf]] {
        let out = run(&[args, &["--host", "host2"]].concat());
        assert_contains(&out, "Records of host2:\n");
        assert_contains(&out, "\n\nRecords of host2+lab:\n");
    }
    let newest = run(&["log", conf, "--host", "host2", "--limit", "1"]);
    assert_contains(&newest, "echo lab");
    assert!(!newest.contains("echo plain"), "{newest}");
    let json = run(&["files", "--host", "host2", "--json"]);
    assert_contains(&json, r#""workspace":"lab""#);

    // On the whole screen, both are in one list.
    let mut log = one.command(TROPS);
    log.args(["log", "-i", conf, "--host", "host2"]);
    log.env("TERM", "xterm");
    let mut screen = Screen::new(log);
    screen.wait_for("RECORDS OF ");
    screen.wait_for("host2 ");
    screen.wait_for("echo plain");
    screen.wait_for("host2+lab ");
    screen.wait_for("echo lab");
    screen.wait_for("q quit");
    screen.type_keys("\r");
    screen.wait_for("Workspace: lab");
    screen.wait_for("+lab");

    // The newest one is compared, and the other one is named.
    // The newest one, or one from any workspace.
    let out = run(&["show", conf, "--host", "host2"]);
    assert_contains(&out, "lab\nThis is version ");
    assert_contains(&out, " of host2+lab, recorded 20");
    assert_contains(&out, "It was also recorded by host2, but not as recently.");
    let hash = |text: &str| {
        let file = place.path().join("hash");
        fs::write(&file, text).unwrap();
        let id = one.command("git").arg("hash-object").arg(&file).output();
        self::text(&id.unwrap().stdout)
    };
    for content in ["plain\n", "lab\n"] {
        let id = hash(content);
        assert_eq!(run(&["show", conf, id.trim(), "--host", "host2"]), content);
    }

    let out = run(&["diff", conf, "--host", "host2"]);
    assert_contains(&out, "(host2+lab, recorded 20");
    assert_contains(&out, "-lab\n+here\n");
    assert_contains(&out, "It was also recorded by host2, but not as recently.");
}

/// Two users on one host. The test runs as one user, so the logs of the other
/// one get their name in the shared repository.
#[test]
fn a_file_that_two_users_change() {
    let shared = Shared::new();
    let place = TempDir::new().unwrap();
    let conf = place.path().canonicalize().unwrap().join("conf");
    fs::write(&conf, "port = 1\n").unwrap();
    let conf = conf.to_str().unwrap();
    let [user, root] = ["user", "root"].map(|_| Host::named("host1", &shared.path()));
    let run = |args: &[&str]| {
        let output = trops(&user, args);
        assert!(output.status.success(), "{args:?} {}", text(&output.stderr));
        text(&output.stdout)
    };

    user.shell(
        "zsh",
        &format!("trops on\ntrops tag 'app#12'\nsed -i.bak s/1/2/ {conf}"),
    );
    sync(&user);
    root.setup(&["--workspace", "root"]);
    let ai = "trops on root --by ai --tool some-agent";
    root.shell(
        "zsh",
        &format!("trops on root\ntrops tag 'app#12'\nsed -i.bak s/2/3/ {conf}"),
    );
    root.shell("zsh", &format!("{ai}\nsed -i.bak s/3/4/ {conf}"));
    user.shell("zsh", &format!("trops on\nsed -i.bak s/4/5/ {conf}"));

    // As long as the records of the other one are not here, nothing changes.
    let table = run(&["log", conf]);
    assert_contains(&table, "(changed outside trops)");
    assert!(!table.contains(" BY "), "{table}");

    sync(&root);
    let clone = TempDir::new().unwrap();
    git(
        clone.path(),
        &[
            "clone",
            "-q",
            "-b",
            "main",
            shared.path().to_str().unwrap(),
            ".",
        ],
    );
    let logs = git(clone.path(), &["ls-files", "host1+root/logs"]);
    assert_eq!(logs.lines().count(), 2);
    let name = trops::users::user_name(trops::users::current_id());
    for log in logs.lines() {
        let log = clone.path().join(log);
        let old = fs::read_to_string(&log).unwrap();
        let new = old.replace(&format!(r#""user":"{name}""#), r#""user":"admin""#);
        assert_ne!(old, new);
        fs::write(log, new).unwrap();
    }
    let who = ["-c", "user.name=t", "-c", "user.email=t@localhost"];
    git(
        clone.path(),
        &[&who[..], &["commit", "-qam", "Rename"]].concat(),
    );
    git(clone.path(), &["push", "-q"]);
    sync(&user);

    let table = run(&["log", conf]);
    let changes: Vec<Vec<&str>> = table
        .lines()
        .map(|line| line.split_whitespace().collect())
        .collect();
    let ends = |line: usize, end: &str| {
        let line = changes[line].join(" ");
        assert!(line.ends_with(end), "{line} | {end}");
    };
    assert_eq!(changes.len(), 6, "{table}");
    ends(1, "(before the first record)");
    ends(2, &format!("modified {name} sed -i.bak s/1/2/ {conf}"));
    ends(3, &format!("modified admin sed -i.bak s/2/3/ {conf}"));
    ends(
        4,
        &format!("modified some-agent (admin) sed -i.bak s/3/4/ {conf}"),
    );
    ends(5, &format!("modified {name} sed -i.bak s/4/5/ {conf}"));
    assert_contains(&run(&["log", conf, "--diff"]), "-port = 2\n+port = 3\n");
    assert_eq!(run(&["log", conf, "--json"]).lines().count(), 4);

    // The versions of the other one can be compared, with their content.
    let version = |line: usize| changes[line][2];
    let diff = run(&["diff", conf, version(3)]);
    assert_contains(&diff, "-port = 3\n+port = 5\n");
    let diff = run(&["diff", conf, version(3), version(4)]);
    assert_contains(&diff, "-port = 3\n+port = 4\n");
    // The last change is still that of this user.
    assert_contains(&run(&["diff", conf]), "-port = 4\n+port = 5\n");
    run(&["files", "--check"]);

    // With another host, each workspace has a table of its own.
    let table = run(&["log", conf, "--host", "host1"]);
    assert_contains(&table, "Records of host1:\n");
    assert_contains(&table, "Records of host1+root:\n");
    assert_contains(&table, "(changed outside trops)");

    // The work with a tag, also as Markdown.
    let table = run(&["log", "--tag", "app#12"]);
    assert_contains(&table, " admin ");
    assert_contains(&table, &format!(" {name} "));
    assert!(!table.contains("human"), "{table}");
    assert_contains(
        &run(&["log", "--tag", "app#12", "--markdown"]),
        "| `admin` |",
    );

    // On the whole screen.
    let mut log = user.command(TROPS);
    log.args(["log", "-i", conf]).env("TERM", "xterm");
    let mut screen = Screen::new(log);
    screen.wait_for("some-agent (admin)");
    screen.wait_for("q quit");
    screen.type_keys("k\r");
    screen.wait_for("AI (some-agent)");
    screen.wait_for("+port = 4");
}

/// The log of another host is not under the control of this one.
#[test]
fn a_content_id_must_be_one() {
    let shared = Shared::new();
    let one = Host::named("host1", &shared.path());
    let repo = Repo::new(one.dir().join("repo"));
    for id in ["", "--batch", "HEAD", "HEAD:host1/root.json"] {
        let error = repo.content(id).unwrap_err().to_string();
        assert_contains(&error, "not a valid content ID");
    }
}

/// A login with SSH from one host to another, and to a third one.
#[test]
fn work_that_ssh_connects() {
    let shared = Shared::new();
    let hosts = ["host1", "host2", "host3"].map(|name| Host::named(name, &shared.path()));
    let ids: Vec<String> = hosts
        .iter()
        .scan(None::<String>, |before, host| {
            let mut on = host.command(TROPS);
            on.args(["on", "--print-session", "--for-shell"]);
            if let Some(before) = before {
                on.arg("--after-ssh")
                    .env("LC_TROPS", format!("{before}:[]"));
            }
            let output = on.output().unwrap();
            assert!(output.status.success(), "{}", text(&output.stderr));
            let id = text(&output.stdout).lines().next().unwrap().to_owned();
            let mut record = host.command(TROPS);
            record.env("TROPS_SESSION", &id);
            record.args(["note", &format!("work of {id}")]);
            assert!(record.status().unwrap().success());
            *before = Some(id.clone());
            Some(id)
        })
        .collect();
    // An AI on the last host, started from the shell of the login.
    let ai = {
        let mut on = hosts[2].command(TROPS);
        on.args([
            "on",
            "--by",
            "ai",
            "--tool",
            "some-agent",
            "--print-session",
        ]);
        let output = on.env("TROPS_SESSION", &ids[2]).output().unwrap();
        let id = text(&output.stdout).trim().to_owned();
        let mut note = hosts[2].command(TROPS);
        note.args(["note", "work of the AI"])
            .env("TROPS_SESSION", &id);
        assert!(note.status().unwrap().success());
        id
    };
    // Other work on the first host.
    hosts[0].shell("bash", "trops on\necho something-else");

    // Before a sync, the other hosts are not known.
    let run = |host: &Host, args: &[&str]| {
        let output = trops(host, args);
        assert!(output.status.success(), "{args:?} {}", text(&output.stderr));
        text(&output.stdout) + &text(&output.stderr)
    };
    let shown = run(&hosts[1], &["show", &format!("{}-2", ids[1])]);
    let line = format!(
        "SSH from:  {} on another host. Its records are not here\n",
        ids[0]
    );
    assert_contains(&shown, &line);
    let in_session = |host: &Host, id: &str, args: &[&str]| {
        let mut log = host.command(TROPS);
        let output = log.arg("log").args(args).env("TROPS_SESSION", id).output();
        let output = output.unwrap();
        (text(&output.stdout), text(&output.stderr))
    };
    // Nobody asked for the work of the other host.
    assert_eq!(in_session(&hosts[1], &ids[1], &[]).1, "");
    let mut status = hosts[1].command(TROPS);
    status
        .args(["status", "--on"])
        .env("TROPS_SESSION", &ids[1]);
    assert_contains(&text(&status.output().unwrap().stdout), &line);
    let log = run(&hosts[1], &["log", "--ssh"]);
    assert_contains(&log, &format!("The records of session {}, where", ids[0]));
    let alone = run(&hosts[0], &["log", "--ssh", "--session", &ids[0]]);
    assert_contains(&alone, "No other work is connected to this session");

    hosts.iter().chain(&hosts).for_each(|host| drop(sync(host)));
    for host in &hosts {
        for id in &ids {
            let log = run(host, &["log", "--ssh", "--session", id]);
            assert_contains(log.lines().next().unwrap(), "HOST");
            for id in &ids {
                assert_contains(&log, &format!("work of {id}"));
            }
            assert!(!log.contains("something-else"), "{log}");
            assert!(!log.contains("are not here"), "{log}");
        }
    }
    // Without a tag, it is the default in each of the sessions.
    let of_ai = (&hosts[2], &ai);
    for (host, id) in hosts.iter().zip(&ids).chain([of_ai]) {
        let (table, message) = in_session(host, id, &[]);
        for id in &ids {
            assert_contains(&table, &format!("work of {id}"));
        }
        assert_contains(&table, "work of the AI");
        assert!(!table.contains("something-else"), "{table}");
        assert_contains(&message, "Use --this-session to see only this session.");
    }
    let (table, message) = in_session(&hosts[0], &ids[0], &["--ssh", "--by", "ai"]);
    assert_contains(&table, "work of the AI");
    assert!(!table.contains(&format!("work of {}", ids[0])), "{table}");
    assert_eq!(message, "");
    // A session that is named is shown alone.
    let log = run(&hosts[0], &["log", "--session", &ids[0]]);
    assert!(!log.contains(&ids[1]), "{log}");

    let line = format!("SSH from:  {} on host1\n", ids[0]);
    let shown = run(&hosts[2], &["show", &format!("{}-2", ids[1])]);
    assert_contains(&shown, &line);
    let first = run(&hosts[2], &["show", &format!("{}-2", ids[0])]);
    assert!(!first.contains("SSH from"), "{first}");
    let mut status = hosts[1].command(TROPS);
    status
        .args(["status", "--on"])
        .env("TROPS_SESSION", &ids[1]);
    assert_contains(&text(&status.output().unwrap().stdout), &line);
}
