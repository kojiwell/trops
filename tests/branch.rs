//! Hosts that share their records on another branch than `main`.

mod common;

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use common::{Host, TROPS, assert_contains};
use tempfile::TempDir;
use trops::config::Config;
use trops::record::{Details, Record};

struct Shared(TempDir);

impl Shared {
    fn new() -> Self {
        let place = TempDir::new().unwrap();
        git(
            place.path(),
            &["init", "-q", "--bare", "-b", "main", "shared.git"],
        );
        Self(place)
    }

    fn path(&self) -> PathBuf {
        self.0.path().join("shared.git")
    }

    fn git(&self, args: &[&str]) -> String {
        git(&self.path(), args)
    }

    fn id(&self, branch: &str) -> String {
        self.git(&["rev-parse", &format!("refs/heads/{branch}")])
    }

    fn branches(&self) -> Vec<String> {
        let names = self.git(&["for-each-ref", "--format=%(refname:short)", "refs/heads"]);
        names.lines().map(str::to_owned).collect()
    }

    /// The folders at the top, in the newest commit and in all earlier ones.
    fn folders(&self, branch: &str) -> (String, bool) {
        let list = |commit: &str| {
            self.git(&["ls-tree", "--name-only", commit])
                .replace('\n', " ")
        };
        let last = list(branch);
        let commits = self.git(&["rev-list", branch]);
        let names: Vec<&str> = last.split(' ').collect();
        let is_same = commits
            .lines()
            .all(|commit| list(commit).split(' ').all(|name| names.contains(&name)));
        (last.trim().to_owned(), is_same)
    }

    /// The logs and every version of a file that they mention are there.
    #[track_caller]
    fn assert_complete(&self, branch: &str, host: &Host, name: &str) {
        let files = self.git(&["ls-tree", "-r", "--name-only", branch]);
        let objects = self.git(&["rev-list", "--objects", branch]);
        for records in host.logs() {
            let end = format!("/{}.jsonl", records[0].id.session);
            let is_log = |file: &&str| file.starts_with(name) && file.contains("/logs/");
            let mut logs = files.lines().filter(is_log);
            let place = logs.find(|file| file.ends_with(&end));
            let place = place.unwrap_or_else(|| panic!("{end} is missing in:\n{files}"));
            let sent = self.git(&["show", &format!("{branch}:{place}")]);
            let sent = sent.lines().map(|line| serde_json::from_str(line).unwrap());
            assert_eq!(sent.collect::<Vec<Record>>(), records);
            for blob in records.iter().flat_map(blobs) {
                assert!(objects.contains(&blob), "{blob} is missing");
            }
        }
    }

    /// Adds a file to a branch, as someone who works on something else.
    fn add(&self, branch: &str, file: &str) {
        let work = TempDir::new().unwrap();
        let path = self.path();
        git(work.path(), &["clone", "-q", path.to_str().unwrap(), "."]);
        if self.branches().iter().any(|name| name == branch) {
            git(
                work.path(),
                &["checkout", "-q", "--detach", &format!("origin/{branch}")],
            );
        }
        let file = work.path().join(file);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "x").unwrap();
        git(work.path(), &["add", "."]);
        let commit = ["commit", "-qm", "x"];
        let name = ["-c", "user.name=u", "-c", "user.email=u@host9"];
        git(work.path(), &[&name[..], &commit].concat());
        let to = format!("HEAD:refs/heads/{branch}");
        git(work.path(), &["push", "-q", "origin", &to]);
    }
}

fn blobs(record: &Record) -> Vec<String> {
    let Details::File(file) = &record.details else {
        return Vec::new();
    };
    let states = [&file.before, &file.after].into_iter().flatten();
    states.filter_map(|state| state.blob.clone()).collect()
}

#[track_caller]
fn git(place: &Path, args: &[&str]) -> String {
    let output = Command::new("git").arg("-C").arg(place).args(args).output();
    let output = output.unwrap();
    assert!(output.status.success(), "{args:?}: {}", err(&output));
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn err(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn trops(host: &Host, args: &[&str]) -> Output {
    host.command(TROPS).args(args).output().unwrap()
}

#[track_caller]
fn run(host: &Host, args: &[&str]) -> String {
    let output = trops(host, args);
    assert!(output.status.success(), "{args:?}: {}", err(&output));
    String::from_utf8(output.stdout).unwrap()
}

#[track_caller]
fn refused(host: &Host, args: &[&str]) -> String {
    let output = trops(host, args);
    assert!(!output.status.success(), "{args:?}");
    err(&output)
}

fn repo(host: &Host, args: &[&str]) -> String {
    git(&host.dir().join("repo"), args)
}

/// Not set up yet. It only syncs when the test says so.
fn unprepared(name: &str) -> Host {
    let host = Host {
        home: TempDir::new().unwrap(),
    };
    fs::create_dir(host.dir()).unwrap();
    host.keep_temporary_content();
    let config = Config::new_file(&name.parse().unwrap());
    let config = config.replace("automatic = true", "automatic = false");
    fs::write(host.dir().join("config.toml"), config).unwrap();
    host
}

fn on_branch(name: &str, shared: &Shared, branch: &str) -> Host {
    let host = unprepared(name);
    let path = shared.path();
    let remote = path.to_str().unwrap();
    let out = run(&host, &["setup", "--remote", remote, "--branch", branch]);
    assert_contains(&out, &format!("  Branch:    {branch}\n"));
    assert!(!out.contains("stays as it is"), "{out}");
    host
}

fn work(host: &Host, text: &str) {
    let run = host.shell(
        "bash",
        &format!("trops on\necho {text} > f\necho {text}2 > f"),
    );
    assert!(!run.err.contains("trops:"), "{}", run.err);
}

fn records(host: &Host) -> usize {
    host.logs().iter().map(Vec::len).sum()
}

/// All commands of all hosts that are known here.
fn log(host: &Host) -> String {
    run(host, &["log", "--since", "1d", "--all", "--json"])
}

#[test]
fn two_hosts_share_another_branch() {
    // The second name could be mixed up with a folder of the first.
    for branch in ["trops", "records/lab1"] {
        let shared = Shared::new();
        shared.add("main", "src/main.rs");
        let main = shared.id("main");
        let one = on_branch("host1", &shared, branch);
        let two = on_branch("host2", &shared, branch);
        for round in 0..2 {
            work(&one, &format!("one{round}"));
            work(&two, &format!("two{round}"));
            run(&one, &["sync", "--yes"]);
            run(&two, &["sync", "--yes"]);
            run(&one, &["sync", "--yes"]);
        }
        shared.assert_complete(branch, &one, "host1");
        shared.assert_complete(branch, &two, "host2");
        assert_contains(&log(&one), "echo two1 > f");
        assert_contains(&log(&two), "echo one1 > f");
        let status = run(&one, &["status"]);
        assert_contains(&status, &format!("\nBranch:    {branch}\n"));
        assert_contains(&status, "nothing to send");

        // Nothing else was touched, and nothing of it is here.
        assert_eq!(shared.id("main"), main);
        assert_eq!(shared.branches().len(), 2);
        assert_eq!(shared.folders(branch), ("host1 host2".to_owned(), true));
        let code = Command::new("git")
            .arg("-C")
            .arg(one.dir().join("repo"))
            .args(["cat-file", "-e", main.trim()])
            .output();
        assert!(!code.unwrap().status.success());
        // The branch stays chosen.
        run(&one, &["setup"]);
        run(
            &one,
            &["setup", "--remote", shared.path().to_str().unwrap()],
        );
        assert_contains(&run(&one, &["status"]), &format!("Branch:    {branch}\n"));
    }
}

#[test]
fn main_is_used_without_a_choice() {
    let shared = Shared::new();
    let one = Host::named("host1", &shared.path());
    // As versions up to 1.0.0-alpha.5 left it.
    repo(&one, &["config", "--unset", "trops.branch"]);
    let all = "+refs/heads/*:refs/remotes/origin/*";
    repo(&one, &["config", "remote.origin.fetch", all]);
    shared.add("other", "src/main.rs");
    work(&one, "a");
    run(&one, &["sync", "--yes"]);
    assert_contains(&run(&one, &["status"]), "\nBranch:    main\n");
    shared.assert_complete("main", &one, "host1");
    let known = repo(
        &one,
        &["for-each-ref", "--format=%(refname)", "refs/remotes"],
    );
    assert_eq!(known, "refs/remotes/origin/main\n");
}

#[test]
fn hosts_on_other_branches_are_not_seen() {
    let shared = Shared::new();
    let one = on_branch("host1", &shared, "lab1");
    let two = on_branch("host2", &shared, "lab2");
    for (host, text) in [(&one, "one"), (&two, "two"), (&one, "one"), (&two, "two")] {
        work(host, text);
        assert_contains(&run(host, &["sync", "--yes"]), "Received: 0 records\n");
    }
    assert!(!log(&one).contains("echo two"));
    assert!(!log(&two).contains("echo one"));
    assert_eq!(shared.branches(), ["lab1", "lab2"]);
    assert_eq!(shared.folders("lab1"), ("host1".to_owned(), true));
    assert_eq!(shared.folders("lab2"), ("host2".to_owned(), true));
}

#[test]
fn a_change_takes_all_own_records_along() {
    let shared = Shared::new();
    let one = Host::named("host1", &shared.path());
    let two = Host::named("host2", &shared.path());
    for round in 0..2 {
        for (host, text) in [(&one, "one"), (&two, "two")] {
            work(host, &format!("{text}{round}"));
            run(host, &["sync", "--yes"]);
        }
    }
    run(&one, &["sync", "--yes"]);
    one.setup(&["--workspace", "lab"]);
    one.shell("bash", "trops on lab\necho lab > f");
    work(&one, "unsent");
    let main = shared.id("main");

    let out = run(&one, &["setup", "--branch", "trops"]);
    assert_contains(&out, "The branch main stays as it is.\n");
    // The records of others stay in their branch, also before the first sync.
    assert!(!log(&one).contains("echo two"));
    let count = records(&one);
    let status = run(&one, &["status"]);
    assert_contains(&status, &format!("never, {count} records to send\n"));
    let out = run(&one, &["sync", "--yes"]);
    assert_contains(&out, &format!("Sent:     {count} records\nReceived: 0"));
    shared.assert_complete("trops", &one, "host1");
    assert_eq!(shared.id("main"), main);
    assert_eq!(
        shared.folders("trops"),
        ("host1+lab host1".to_owned(), true)
    );
    let log_of = |branch: &str| shared.git(&["log", "--format=%an %s", branch, "--", "host1"]);
    assert!(log_of("trops").ends_with(&log_of("main")));
    assert_eq!(repo(&one, &["status", "--porcelain"]), "");

    // The other host follows.
    run(&two, &["setup", "--branch", "trops"]);
    assert_contains(
        &run(&two, &["sync", "--yes"]),
        &format!("Received: {count} records"),
    );
    assert_contains(&run(&one, &["sync", "--yes"]), "from host2\n");
    assert_contains(&log(&one), "echo two1 > f");
    shared.assert_complete("trops", &two, "host2");
    assert_eq!(shared.id("main"), main);
    // With the same branch, nothing changes.
    let head = repo(&one, &["rev-parse", "HEAD"]);
    let out = run(&one, &["setup", "--branch", "trops"]);
    assert!(!out.contains("stays as it is"), "{out}");
    assert_eq!(repo(&one, &["rev-parse", "HEAD"]), head);
}

#[test]
fn a_change_can_be_undone() {
    // If this host was the first one, the start of its history stays the same.
    for is_first in [false, true] {
        let shared = Shared::new();
        let one = Host::named("host1", &shared.path());
        let two = Host::named("host2", &shared.path());
        let mut hosts = [(&two, "two"), (&one, "a"), (&two, "more"), (&one, "b")];
        if is_first {
            hosts.rotate_left(1);
        }
        for (host, text) in hosts {
            work(host, text);
            run(host, &["sync", "--yes"]);
        }
        for round in 0..2 {
            for branch in ["trops", "main"] {
                let before = shared.branches().contains(&branch.to_owned());
                let before = before.then(|| shared.id(branch));
                run(&one, &["setup", "--branch", branch]);
                if round != 1 {
                    work(&one, &format!("{branch}{round}"));
                }
                let output = trops(&one, &["sync", "--yes"]);
                assert!(output.status.success());
                assert_eq!(err(&output), "");
                shared.assert_complete(branch, &one, "host1");
                if let Some(before) = before {
                    shared.git(&["merge-base", "--is-ancestor", before.trim(), branch]);
                }
                // Nothing was sent twice.
                let commits = shared.git(&["rev-list", branch, "--", "host1"]);
                let states = commits
                    .lines()
                    .map(|commit| shared.git(&["rev-parse", &format!("{commit}:host1")]));
                let different: HashSet<String> = states.collect();
                assert_eq!(different.len(), commits.lines().count());
            }
        }
        assert_contains(&log(&one), "echo two > f");
        assert_eq!(shared.folders("trops"), ("host1".to_owned(), true));
        shared.assert_complete("main", &two, "host2");
        assert_eq!(repo(&one, &["status", "--porcelain"]), "");
    }
}

/// While this host was away, another machine took its name in the old branch.
#[test]
fn another_machine_with_the_same_name_is_still_noticed() {
    let shared = Shared::new();
    let one = Host::named("host1", &shared.path());
    work(&one, "a");
    run(&one, &["sync", "--yes"]);
    run(&one, &["setup", "--branch", "trops"]);
    run(&one, &["sync", "--yes"]);
    let trops = shared.id("trops");
    shared.add("main", "host1/logs/other.jsonl");
    let main = shared.id("main");

    let text = refused(&one, &["setup", "--branch", "main"]);
    assert_contains(&text, "host1 is already used in the shared repository");
    // The branch that works stays in use.
    assert_contains(&run(&one, &["status"]), "\nBranch:    trops\n");
    work(&one, "b");
    run(&one, &["sync", "--yes"]);
    shared.assert_complete("trops", &one, "host1");
    assert_ne!(shared.id("trops"), trops);
    assert_eq!(shared.id("main"), main);

    // Another machine that starts with this name.
    let two = unprepared("host1");
    let path = shared.path();
    let remote = path.to_str().unwrap();
    let text = refused(&two, &["setup", "--remote", remote, "--branch", "trops"]);
    assert_contains(&text, "host1 is already used in the shared repository");
}

#[test]
fn a_branch_with_other_things_is_refused() {
    let shared = Shared::new();
    shared.add("code", "src/main.rs");
    shared.add("trops", "README.md");
    let code = shared.id("code");
    let one = Host::named("host1", &shared.path());
    work(&one, "a");
    let text = refused(&one, &["setup", "--branch", "code"]);
    assert_contains(
        &text,
        "the branch code of the shared repository holds other things, such as src/",
    );
    run(&one, &["sync", "--yes"]);
    assert_eq!(shared.id("code"), code);

    // Files at the top are fine.
    run(&one, &["setup", "--branch", "trops"]);
    run(&one, &["sync", "--yes"]);
    shared.assert_complete("trops", &one, "host1");
    shared.add("trops", "src/main.rs");
    work(&one, "b");
    assert_contains(
        &refused(&one, &["sync", "--yes"]),
        "the branch trops of the",
    );

    // A new host is not left on a branch that nobody chose.
    let two = unprepared("host2");
    let path = shared.path();
    let remote = path.to_str().unwrap();
    refused(&two, &["setup", "--remote", remote, "--branch", "code"]);
    assert!(!repo(&two, &["config", "--list"]).contains("remote.origin"));
    run(&two, &["setup", "--remote", remote, "--branch", "main"]);
    run(&two, &["sync", "--yes"]);

    // The usual branch has source code, and then another one is chosen.
    let other = Shared::new();
    other.add("main", "src/main.rs");
    let three = unprepared("host3");
    let path = other.path();
    let text = refused(&three, &["setup", "--remote", path.to_str().unwrap()]);
    assert_contains(&text, "trops setup --branch <name>");
    run(&three, &["setup", "--branch", "trops"]);
    work(&three, "c");
    run(&three, &["sync", "--yes"]);
    other.assert_complete("trops", &three, "host3");
}

#[test]
fn a_change_that_was_stopped() {
    let shared = Shared::new();
    let one = Host::named("host1", &shared.path());
    let two = Host::named("host2", &shared.path());
    for host in [&two, &one] {
        work(host, "a");
        run(host, &["sync", "--yes"]);
    }
    let set = |name: &str, value: &str| repo(&one, &["config", name, value]);

    // The history was changed, but not the branch.
    run(&one, &["setup", "--branch", "trops"]);
    set("trops.branch", "main");
    repo(&one, &["update-ref", "-d", "refs/remotes/origin/main"]);
    work(&one, "b");
    run(&one, &["sync", "--yes"]);
    shared.assert_complete("main", &one, "host1");
    shared.assert_complete("main", &two, "host2");
    assert_eq!(shared.branches(), ["main"]);

    // The same, before the files followed. They are those of all hosts.
    let mixed = repo(&one, &["rev-parse", "HEAD"]);
    run(&one, &["setup", "--branch", "trops"]);
    set("trops.branch", "main");
    repo(&one, &["read-tree", mixed.trim()]);
    work(&one, "c");
    run(&one, &["sync", "--yes"]);
    shared.assert_complete("main", &one, "host1");
    shared.assert_complete("main", &two, "host2");
    assert_eq!(repo(&one, &["status", "--porcelain"]), "");

    // At any other moment.
    for round in 0..6 {
        let branch = ["trops", "main"][round % 2];
        let mut setup = one.command(TROPS);
        let mut setup = setup.args(["setup", "--branch", branch]).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(round as u64 * 50));
        setup.kill().unwrap();
        setup.wait().unwrap();
        // Git may have been stopped while it wrote.
        for name in ["config", "index", "refs/heads/main"] {
            let _ = fs::remove_file(one.dir().join(format!("repo/.git/{name}.lock")));
        }
        work(&one, &format!("k{round}"));
        run(&one, &["sync", "--yes"]);
        let status = run(&one, &["status"]);
        let line = status.lines().find_map(|line| line.strip_prefix("Branch:"));
        shared.assert_complete(line.unwrap().trim(), &one, "host1");
        shared.assert_complete("main", &two, "host2");
    }
    run(&one, &["setup", "--branch", "trops"]);
    run(&one, &["sync", "--yes"]);
    shared.assert_complete("trops", &one, "host1");
    assert_eq!(shared.folders("trops"), ("host1".to_owned(), true));
}

#[test]
fn a_change_during_a_sync_and_while_recording() {
    let shared = Shared::new();
    let one = Host::named("host1", &shared.path());
    let two = Host::named("host2", &shared.path());
    for host in [&two, &one, &two] {
        work(host, "a");
        run(host, &["sync", "--yes"]);
    }
    std::thread::scope(|scope| {
        scope.spawn(|| (0..3).for_each(|round| work(&one, &format!("r{round}"))));
        scope.spawn(|| (0..6).for_each(|_| drop(run(&one, &["sync", "--yes"]))));
        scope.spawn(|| {
            for branch in ["trops", "main", "trops"] {
                std::thread::sleep(Duration::from_millis(150));
                run(&one, &["setup", "--branch", branch]);
            }
        });
    });
    run(&one, &["sync", "--yes"]);
    shared.assert_complete("trops", &one, "host1");
    shared.assert_complete("main", &two, "host2");
    assert_eq!(shared.folders("trops"), ("host1".to_owned(), true));
    assert_eq!(repo(&one, &["status", "--porcelain"]), "");
}

#[test]
fn a_change_without_the_network() {
    let shared = Shared::new();
    let one = Host::named("host1", &shared.path());
    work(&one, "a");
    run(&one, &["sync", "--yes"]);
    let away = shared.0.path().join("away.git");
    fs::rename(shared.path(), &away).unwrap();
    let output = trops(&one, &["setup", "--branch", "trops"]);
    assert!(output.status.success());
    assert_contains(&err(&output), "The first trops sync will");
    fs::rename(&away, shared.path()).unwrap();
    run(&one, &["sync", "--yes"]);
    shared.assert_complete("trops", &one, "host1");
}

/// The branch and the repository change in one step.
#[test]
fn another_repository_and_another_branch() {
    let (old, new) = (Shared::new(), Shared::new());
    let one = Host::named("host1", &old.path());
    let two = Host::named("host2", &old.path());
    for host in [&two, &one] {
        work(host, "a");
        run(host, &["sync", "--yes"]);
    }
    let path = new.path();
    let remote = path.to_str().unwrap();
    run(&one, &["setup", "--remote", remote, "--branch", "trops"]);
    run(&one, &["sync", "--yes"]);
    new.assert_complete("trops", &one, "host1");
    assert_eq!(new.branches(), ["trops"]);
    assert_eq!(new.folders("trops"), ("host1".to_owned(), true));
    assert_eq!(old.branches(), ["main"]);
}

#[test]
fn a_name_that_is_not_possible() {
    let shared = Shared::new();
    let one = Host::named("host1", &shared.path());
    let config = repo(&one, &["config", "--local", "--list"]);
    for name in [
        "",
        "a b",
        "a..b",
        "*",
        "a:b",
        "-d",
        "--force",
        "refs/heads/a",
        "HEAD",
        "a.lock",
        "/a",
        "@{-1}",
        "a\nb",
    ] {
        let text = refused(&one, &["setup", "--branch", name]);
        assert_contains(&text, "cannot be the name of a branch");
    }
    assert_eq!(repo(&one, &["config", "--local", "--list"]), config);

    let alone = Host::new();
    let text = refused(&alone, &["setup", "--branch", "trops"]);
    assert_contains(
        &text,
        "Give both: trops setup --remote <url> --branch <name>",
    );
}
