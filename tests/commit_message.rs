//! The tags in the messages of the commits with changed files.

mod common;

use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::process::Command;

use common::{Host, TROPS, assert_contains};
use tempfile::TempDir;
use trops::git::{Filter, Repo, blob_id};

fn trops(host: &Host, env: &[(&str, &str)], args: &[&str]) -> String {
    let mut command = host.command(TROPS);
    let output = command.envs(env.iter().copied()).args(args).output();
    let output = output.unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{args:?}: {error}");
    String::from_utf8(output.stdout).unwrap()
}

fn git(repo: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    command.current_dir(repo).args(["-c", "user.name=user1"]);
    command.args(["-c", "user.email=user1@host1"]);
    let output = command.args(args).output().unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{args:?}: {error}");
    String::from_utf8(output.stdout).unwrap()
}

/// The oldest first, without the one of the setup. Only the names of the files,
/// without their directory.
fn messages(host: &Host) -> Vec<String> {
    let list = git(
        &host.dir().join("repo"),
        &["log", "--reverse", "--format=%B%x00"],
    );
    let all = list.split('\0').map(str::trim);
    let all = all.filter(|message| !message.is_empty() && !message.starts_with("Set up "));
    all.map(|message| {
        let (first, rest) = message.split_once('\n').unwrap_or((message, ""));
        match first.starts_with("Record /") {
            true => format!("{}\n{rest}", first.rsplit('/').next().unwrap()),
            false => message.to_owned(),
        }
    })
    .map(|message| message.trim_end().to_owned())
    .collect()
}

#[test]
fn the_tags_of_the_moment() {
    for shell in ["zsh", "bash"] {
        let host = Host::new();
        host.shell(
            shell,
            "trops on\necho 1 >f\ntrops tag 'owner/app#12' b\necho 2 >f\necho 1 >g; echo 1 >h\n\
             trops tag --remove b\nrm g\ntrops tag --clear\necho 3 >f",
        );
        assert_eq!(
            messages(&host),
            [
                "f",
                "f\n\nTags: owner/app#12, b",
                "Record 2 files\n\nTags: owner/app#12, b",
                "g\n\nTags: owner/app#12",
                "f",
            ],
            "{shell}"
        );
    }
}

#[test]
fn the_version_before_the_work_has_no_tags() {
    let host = Host::new();
    let home = host.home.path();
    fs::write(home.join("f"), "from someone else\n").unwrap();
    fs::write(home.join("k"), "1\n").unwrap();
    host.shell(
        "bash",
        "trops on\ntrops tag '#12'\necho 1 >>f\ntrops add k\nrm k\ntrops capture -- echo 1",
    );
    let all = messages(&host);
    assert_eq!(
        all[..4],
        ["f", "f\n\nTags: #12", "k\n\nTags: #12", "k\n\nTags: #12"]
    );
    // An output is no changed file.
    assert!(all[4].starts_with("Record the output of "), "{all:?}");
    assert!(!all[4].contains("#12"));
    assert_eq!(all.len(), 5);
}

/// They come from the session of the AI, and not from the shell.
#[test]
fn an_ai() {
    let host = Host::new();
    let id = trops(
        &host,
        &[],
        &[
            "on",
            "--by",
            "ai",
            "--tool",
            "some-agent",
            "--print-session",
        ],
    );
    let env = [("TROPS_SESSION", id.trim())];
    let run = |args: &[&str]| trops(&host, &env, args);
    run(&["tag", "#12", "fix"]);
    run(&["record-command", "--before", "--", "echo 1 >f"]);
    fs::write(host.home.path().join("f"), "1\n").unwrap();
    run(&["record-command", "--exit", "0", "--", "echo 1 >f"]);
    run(&["record-file", "--before", "g"]);
    fs::write(host.home.path().join("g"), "1\n").unwrap();
    run(&["record-file", "g"]);
    // Without a hook, `trops capture` records the files itself.
    run(&["capture", "--", "sh", "-c", "echo 2 >h", "h"]);
    let all = messages(&host);
    let files: Vec<_> = all.iter().filter(|text| !text.contains("output")).collect();
    assert_eq!(
        files,
        [
            "f\n\nTags: #12, fix",
            "g\n\nTags: #12, fix",
            "h\n\nTags: #12, fix"
        ]
    );
}

#[test]
fn the_setting() {
    let host = Host::new();
    let config = host.dir().join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    assert_contains(&text, "# [tags]\n# in_commits = false\n");
    let off = text.replace("# [tags]\n# in_commits", "[tags]\nin_commits");
    fs::write(&config, &off).unwrap();
    host.shell("bash", "trops on\ntrops tag '#12'\necho 1 >f");
    assert_eq!(messages(&host), ["f"]);

    fs::write(&config, off.replace("= false", "= \"no\"")).unwrap();
    let run = host.shell("bash", "trops on\necho 2 >f");
    assert_contains(&run.err, "in_commits = \"no\"");
}

/// Commits that send the logs are about the work of everyone.
#[test]
fn the_logs_have_no_tags() {
    let place = TempDir::new().unwrap();
    let shared = place.path().join("shared.git");
    git(place.path(), &["init", "-q", "--bare", "shared.git"]);
    let host = Host::named("host1", &shared);
    host.shell("bash", "trops on\ntrops tag '#12'\necho 1 >f");
    trops(&host, &[], &["sync"]);
    let sent = git(&shared, &["log", "--format=%B%x00", "--all"]);
    let (with, without): (Vec<_>, Vec<_>) = sent.split('\0').partition(|text| text.contains("#12"));
    assert_eq!(with.len(), 1, "{sent}");
    assert!(with[0].trim().ends_with("/f\n\nTags: #12"));
    assert!(without.iter().any(|text| text.trim() == "Record the logs"));
}

/// The message after everything about `deleted` was deleted, if the content has
/// to stay. `file` is the one that the commit has.
fn after_deletion(message: &str, file: &str, deleted: &str) -> String {
    let place = TempDir::new().unwrap();
    let repo = place.path();
    git(repo, &["init", "-q", "-b", "main"]);
    git(repo, &["commit", "-q", "--allow-empty", "-m", "Set up"]);
    let path = repo.join("host1/files").join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "1\n").unwrap();
    git(repo, &["add", "."]);
    git(repo, &["commit", "-q", "-m", message]);
    let head = git(repo, &["rev-parse", "HEAD"]);
    let filter = Filter {
        folders: vec!["host1".to_owned()],
        files: HashSet::from([deleted.to_owned()]),
        used: HashSet::from([(format!("host1/files/{file}"), blob_id(b"1\n"))]),
        ..Filter::default()
    };
    let new = Repo::new(repo.to_owned()).rewrite(head.trim(), &[], &filter, &[]);
    let new = new.unwrap().unwrap();
    git(repo, &["log", "-1", "--format=%B", &new])
        .trim()
        .to_owned()
}

#[test]
fn the_name_of_a_deleted_file() {
    for (message, file) in [
        ("Record /a", "a"),
        ("Record /a\n\nTags: #12, b", "a"),
        // These were written by earlier versions, which had no tags.
        ("Record /a\nb", "a\nb"),
        ("Record /a\n\nTags: b", "a\n\nTags: b"),
        ("Record /a \n\n\nb ", "a \n\n\nb "),
    ] {
        assert_eq!(
            after_deletion(message, file, file),
            "Record a file",
            "{message:?}"
        );
    }
    for (message, file, deleted) in [
        ("Record /a\n\nTags: #12", "a", "b"),
        ("Record /a\n\nTags: b", "a", "a\n\nTags: b"),
        ("Record /a\n\nTags: b", "a\n\nTags: b", "a"),
        ("Record /a\nb", "a\nb", "a"),
        ("Record 2 files\n\nTags: a", "a", "a"),
        ("Record a file\n\nTags: #12", "a", "a"),
    ] {
        assert_eq!(
            after_deletion(message, file, deleted),
            message,
            "{deleted:?}"
        );
    }
}

/// `trops remove` deletes the commits, whatever the tags are.
#[test]
fn removing_a_file() {
    let host = Host::new();
    host.shell(
        "bash",
        "trops on\ntrops tag '#12' b\necho 1 >secret-name\necho 1 >b\necho 2 >b; echo 2 >secret-name",
    );
    trops(&host, &[], &["remove", "--yes", "secret-name"]);
    assert_eq!(
        messages(&host),
        ["b\n\nTags: #12, b", "Record 2 files\n\nTags: #12, b"]
    );
    let repo = host.dir().join("repo");
    let all = git(&repo, &["log", "--all", "--format=%B", "--name-only"]);
    assert!(!all.contains("secret-name"), "{all}");
    trops(&host, &[], &["files", "--check"]);
    git(&repo, &["fsck", "--strict"]);
}
