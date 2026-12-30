//! `trops files --check`: the recorded files that are different now.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use common::{Host, TROPS, assert_contains, without_time};

struct Checked {
    code: i32,
    out: String,
    err: String,
}

fn check(host: &Host, args: &[&str]) -> Checked {
    let mut command = host.command(TROPS);
    command.args(["files", "--check"]).args(args);
    run(command)
}

fn run(mut command: Command) -> Checked {
    let output = command.output().unwrap();
    Checked {
        code: output.status.code().unwrap(),
        out: String::from_utf8(output.stdout).unwrap(),
        err: String::from_utf8(output.stderr).unwrap(),
    }
}

/// The difference and the file, without the time and the directory of the test.
fn list(host: &Host, args: &[&str]) -> Vec<String> {
    let home = format!("{}/", host.home.path().canonicalize().unwrap().display());
    let lines = check(host, args).out;
    let words = |line: &str| {
        let line = line.replace(&home, "");
        without_time(&line)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    lines.lines().skip(1).map(words).collect()
}

fn mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

/// Everything in the trops directory, with the time of its last change.
fn snapshot(dir: &Path) -> BTreeMap<PathBuf, (SystemTime, Vec<u8>)> {
    let mut all = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let time = fs::symlink_metadata(&path).unwrap().modified().unwrap();
        if path.is_dir() {
            all.extend(snapshot(&path));
            all.insert(path, (time, Vec::new()));
        } else {
            let content = fs::read(&path).unwrap();
            all.insert(path, (time, content));
        }
    }
    all
}

#[test]
fn each_kind_of_difference_is_told_apart() {
    let host = Host::new();
    let at = |name: &str| host.home.path().join(name);
    host.shell(
        "zsh",
        "umask 022; trops on\nfor f in same content mode both gone closed dir back; do; echo 1 >$f; done\n\
         trops add same content mode both gone closed dir back\nrm back",
    );
    let first = check(&host, &["same"]);
    assert_eq!((first.code, first.out.as_str()), (0, ""));
    assert_eq!(first.err, "The file is as it was recorded.\n");
    let all = check(&host, &[]);
    assert_eq!((all.code, all.out.as_str()), (0, ""));
    assert_eq!(all.err, "All 8 files are as they were recorded.\n");

    fs::write(at("content"), "2\n").unwrap();
    mode(&at("mode"), 0o600);
    fs::write(at("both"), "2\n").unwrap();
    mode(&at("both"), 0o755);
    fs::remove_file(at("gone")).unwrap();
    fs::remove_file(at("dir")).unwrap();
    fs::create_dir(at("dir")).unwrap();
    fs::write(at("back"), "1\n").unwrap();

    let before = snapshot(&host.dir());
    let mut found = list(&host, &[]);
    found.sort();
    assert_eq!(
        found,
        [
            "changed (0644 -> 0600) mode",
            "changed (content) content",
            "changed (content, 0644 -> 0755) both",
            "created back",
            "deleted gone",
            "replaced (not a regular file) dir",
        ]
    );
    let table = check(&host, &[]);
    assert_eq!((table.code, table.err.as_str()), (1, ""));
    assert!(
        table.out.starts_with("LAST RECORD  DIFFERENCE"),
        "{}",
        table.out
    );
    // Asking does not make the difference go away.
    assert_eq!(snapshot(&host.dir()), before);

    let json = check(&host, &["--json", "both"]);
    let json: serde_json::Value = serde_json::from_str(&json.out).unwrap();
    assert_eq!(json["difference"], "changed");
    assert_eq!(json["content"], "different");
    assert_eq!(json["before"]["mode"], "0644");
    assert_eq!(json["after"]["mode"], "0755");
    assert_ne!(json["before"]["blob"], json["after"]["blob"]);

    host.shell("zsh", "trops on\ntrops add content gone");
    assert_eq!(check(&host, &["content"]).code, 0);
    assert_eq!(check(&host, &["gone"]).code, 0);
}

#[test]
fn a_file_that_cannot_be_read_is_an_error() {
    let host = Host::new();
    let at = |name: &str| host.home.path().join(name);
    fs::create_dir(at("closed")).unwrap();
    host.shell(
        "zsh",
        "umask 022; trops on\necho 1 >closed/f\necho 1 >loop\necho 1 >g\necho 1 >h\nchmod 000 h",
    );
    assert_eq!(check(&host, &[]).code, 0);

    fs::write(at("g"), "2\n").unwrap();
    fs::remove_file(at("loop")).unwrap();
    symlink("loop", at("loop")).unwrap();
    mode(&at("closed"), 0o000);
    let result = check(&host, &[]);
    let found = list(&host, &[]);
    let one = check(&host, &["closed/f"]);
    mode(&at("closed"), 0o755);

    // Also if another file is different.
    assert_eq!(result.code, 2);
    assert_contains(&result.err, "trops: 2 files could not be read");
    assert_eq!(found.len(), 3, "{found:?}");
    assert_eq!(found[0], "unreadable closed/f");
    assert!(found[1].starts_with("unreadable (") && found[1].ends_with(" loop"));
    assert_eq!(found[2], "changed (content) g");
    assert_eq!(one.code, 2);
    assert_contains(&one.err, "trops: one file could not be read");
}

#[test]
fn content_that_was_recorded_but_is_closed_now_is_unknown() {
    let host = Host::new();
    let path = host.home.path().canonicalize().unwrap().join("f");
    host.shell("zsh", "umask 022; trops on\necho 1 >f");
    mode(&path, 0o000);
    // The mode alone is a difference.
    assert_eq!(
        list(&host, &[]),
        ["changed (0644 -> 0000, content not compared: unreadable) f"]
    );
    assert_eq!(check(&host, &[]).code, 1);

    // As after a command with `sudo`, which can read the content.
    for entry in fs::read_dir(host.dir().join("live")).unwrap() {
        let log = entry.unwrap().path();
        let text = fs::read_to_string(&log).unwrap();
        fs::write(&log, text.replace("\"0644\"", "\"0000\"")).unwrap();
    }
    assert_eq!(list(&host, &[]), ["unreadable f"]);
    assert_eq!(check(&host, &[]).code, 2);
}

#[test]
fn files_without_content_are_compared_as_far_as_possible() {
    let host = Host::new();
    let at = |name: &str| host.home.path().join(name);
    fs::create_dir(at("quiet")).unwrap();
    let big = "x".repeat(1_000_001);
    fs::write(at("big-source"), &big).unwrap();
    host.shell(
        "zsh",
        "umask 022; trops on\ntrops no-content add quiet\necho 1 >.env\necho 1 >quiet/f\n\
         cp big-source big\necho 1 >grows\necho 1 >key\necho 1 >quiet/added\ntrops add quiet/added",
    );
    let first = check(&host, &[]);
    assert_eq!((first.code, first.out.as_str()), (0, ""));
    assert_contains(&first.err, "The content of 3 files was not compared");

    // Nobody can see these, and trops says so.
    fs::write(at(".env"), "2\n").unwrap();
    let hidden = check(&host, &[".env"]);
    assert_eq!((hidden.code, hidden.out.as_str()), (0, ""));
    assert_contains(&hidden.err, "The content of one file was not compared");

    mode(&at(".env"), 0o600);
    mode(&at("quiet/f"), 0o600);
    mode(&at("big"), 0o600);
    fs::write(at("grows"), &big).unwrap();
    let key = format!("-----BEGIN {}-----\n", "PRIVATE KEY");
    fs::write(at("key"), key).unwrap();
    // Its content was asked for with `trops add`.
    fs::write(at("quiet/added"), "2\n").unwrap();
    let mut found = list(&host, &[]);
    found.sort();
    assert_eq!(
        found,
        [
            "changed (0644 -> 0600, content not compared: no content) quiet/f",
            "changed (0644 -> 0600, content not compared: secret) .env",
            "changed (0644 -> 0600, content not compared: too large) big",
            "changed (content) grows",
            "changed (content) key",
            "changed (content) quiet/added",
        ]
    );
    let json = check(&host, &["--json", ".env"]).out;
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json["content"], "not-compared");
    assert_eq!(json["skipped"], "secret");
    assert_eq!(json["after"]["blob"], serde_json::Value::Null);
}

#[test]
fn the_options_choose_files_and_not_versions() {
    let host = Host::new();
    let at = |name: &str| host.home.path().join(name);
    fs::create_dir(at("dir")).unwrap();
    host.shell(
        "zsh",
        "trops on\ntrops tag app#12\necho 1 >f\necho 1 >dir/g\ntrops tag app#13\necho 2 >f\necho 1 >h",
    );
    // The last version of `f` has another tag.
    let tagged = check(&host, &["--tag", "app#12"]);
    assert_eq!(tagged.code, 0, "{}", tagged.out);
    assert_eq!(tagged.err, "All 2 files are as they were recorded.\n");

    for name in ["f", "dir/g", "h"] {
        fs::write(at(name), "3\n").unwrap();
    }
    assert_eq!(
        list(&host, &["--tag", "app#12"]),
        ["changed (content) dir/g", "changed (content) f"]
    );
    assert_eq!(list(&host, &["dir"]), ["changed (content) dir/g"]);
    assert_eq!(
        list(&host, &["--since", "1h", "h"]),
        ["changed (content) h"]
    );
    let nobody = check(&host, &["--by", "ai"]);
    assert_eq!((nobody.code, nobody.out.as_str()), (0, ""));
    assert_eq!(nobody.err, "There is no file to check.\n");
}

#[test]
fn removed_files_and_other_workspaces_are_left_out() {
    let host = Host::new();
    host.setup(&["--workspace", "work"]);
    host.shell(
        "zsh",
        "trops on\necho 1 >f\necho 1 >g\ntrops remove --keep-records f",
    );
    host.shell("zsh", "trops on work\necho 1 >w");
    for name in ["f", "w"] {
        fs::write(host.home.path().join(name), "2\n").unwrap();
    }
    let result = check(&host, &[]);
    assert_eq!((result.code, result.out.as_str()), (0, ""));
    assert_eq!(result.err, "The file is as it was recorded.\n");
    let removed = check(&host, &["f"]);
    assert_eq!(removed.code, 2);
    assert_contains(&removed.err, "it is not recorded any more");

    let work = host.shell("zsh", "trops on work\ntrops files --check; echo code $?");
    assert_contains(&work.out, "/w\ncode 1\n");
}

#[test]
fn errors_are_not_mistaken_for_differences() {
    let host = Host::new();
    let empty = check(&host, &[]);
    assert_eq!(
        (empty.code, empty.err.as_str()),
        (0, "There is no file to check.\n")
    );

    host.shell("zsh", "trops on\necho 1 >f");
    let wrong = check(&host, &["ff"]);
    assert_eq!(wrong.code, 2);
    assert_contains(&wrong.err, "nothing was recorded at or below");
    // It is about the files that are here.
    assert_eq!(check(&host, &["--host", "host2"]).code, 2);

    fs::write(host.dir().join("config.toml"), "broken").unwrap();
    assert_eq!(check(&host, &[]).code, 2);
    let mut command = host.command(TROPS);
    command
        .args(["files", "--check"])
        .env("TROPS_DIR", "/nowhere");
    assert_eq!(run(command).code, 2);
}

#[test]
fn odd_names_do_not_change_the_terminal() {
    let host = Host::new();
    let name = "a\u{1b}[31m\nb";
    fs::write(host.home.path().join(name), "1\n").unwrap();
    host.shell("zsh", "trops on\ntrops add a*");
    fs::write(host.home.path().join(name), "2\n").unwrap();
    let result = check(&host, &[]);
    assert_eq!(result.code, 1);
    assert_contains(&result.out, "a [31m ↵ b\n");
    assert_eq!(result.out.lines().count(), 2);
}
