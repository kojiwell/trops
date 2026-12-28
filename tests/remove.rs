//! `trops remove`: files that are not recorded any more.

mod common;

use std::fs;
use std::process::Output;

use common::{Host, SHELLS, TROPS, assert_contains, lines};
use trops::record::{Change, Details, FileChange};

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

/// The end of each path, and the change.
fn changes(host: &Host) -> Vec<(String, Change)> {
    let name = |file: &FileChange| file.path.rsplit('/').next().unwrap().to_owned();
    files(host)
        .iter()
        .map(|file| (name(file), file.change))
        .collect()
}

/// Records of two sessions in the same second have no order.
fn next_second() {
    std::thread::sleep(std::time::Duration::from_millis(1100));
}

fn trops(host: &Host, args: &[&str]) -> Output {
    host.command(TROPS).args(args).output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn a_removed_file_is_left_alone_until_it_is_added_again() {
    use Change::{Created, Modified};
    for shell in SHELLS {
        let host = Host::new();
        let run = host.shell(
            shell,
            "trops on\necho 1 >f\necho 1 >g\ntrops remove --keep-records f\necho 2 >f\necho 2 >g\nrm f\necho 3 >f",
        );
        assert!(!run.err.contains("trops:"), "{}", run.err);
        assert_contains(
            &run.out,
            "/f is not recorded from now on. Earlier records stay.",
        );
        let (f, g) = ("f".to_owned(), "g".to_owned());
        let first = [(f.clone(), Created), (g.clone(), Created), (g, Modified)];
        assert_eq!(changes(&host), first, "{shell}");
        // The commands are still there.
        assert_contains(&lines(&host).join("\n"), "rm f\necho 3 >f");

        // The history stays, and the list says what is going on.
        let home = host.home.path().canonicalize().unwrap();
        let path = home.join("f");
        let path = path.to_str().unwrap();
        let log = trops(&host, &["log", path]);
        assert_contains(&text(&log.stdout), "created");
        assert_contains(&text(&log.stderr), "This file is not recorded any more.");
        let list = text(&trops(&host, &["files"]).stdout);
        assert_contains(&list, "/f (not recorded any more)\n");
        assert_contains(&list, "/g\n");
        let json = text(&trops(&host, &["files", "--json", path]).stdout);
        assert_contains(&json, "\"removed\":true");

        // The version of now is recorded, and then every change.
        next_second();
        let run = host.shell(shell, "trops on\ntrops add f\necho 4 >f");
        assert_contains(&run.out, "/f was recorded.\n");
        assert_contains(&run.out, "its changes are recorded again");
        let all = files(&host);
        let of_f: Vec<_> = all.iter().filter(|file| file.path == path).collect();
        assert_eq!(of_f.len(), 3);
        assert_eq!(of_f[1].before, of_f[0].after);
        assert_eq!(of_f[2].before, of_f[1].after);
        assert!(!text(&trops(&host, &["files"]).stdout).contains("any more"));
    }
}

/// In the same line, and with a change before it.
#[test]
fn lines_that_do_both() {
    let host = Host::new();
    host.shell(
        "bash",
        "trops on\necho 1 >f\necho 2 >f; trops remove --keep-records f",
    );
    assert_eq!(changes(&host).len(), 1);
    next_second();
    host.shell("bash", "trops on\necho 3 >f; trops add f");
    let last = files(&host).pop().unwrap();
    let blob = last.after.unwrap().blob.unwrap();
    assert_eq!(blob, trops::git::blob_id(b"3\n"));
}

/// Edits of an AI tool and of an editor come in this way.
#[test]
fn edits_without_a_command() {
    let host = Host::new();
    let path = host.home.path().join("f");
    fs::write(&path, "1").unwrap();
    let id = trops(
        &host,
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
    let edit = |content: &str, with_before: bool| {
        let record = |args: &[&str]| {
            let mut command = host.command(TROPS);
            command.env("TROPS_SESSION", id.trim()).args(args).arg("f");
            let output = command.output().unwrap();
            assert!(output.status.success(), "{}", text(&output.stderr));
        };
        if with_before {
            record(&["record-file", "--before"]);
        }
        fs::write(&path, content).unwrap();
        record(&["record-file"]);
    };
    edit("2", true);
    assert_eq!(changes(&host).len(), 1);
    assert!(
        trops(&host, &["remove", "--keep-records", "f"])
            .status
            .success()
    );
    edit("three", true);
    edit("four", false);
    assert_eq!(changes(&host).len(), 1);
}

#[test]
fn what_can_be_removed() {
    let host = Host::new();
    fs::create_dir(host.home.path().join("dir")).unwrap();
    host.shell("bash", "trops on\necho 1 >gone\nrm gone");

    let remove = |args: &[&str]| trops(&host, &[&["remove", "--keep-records"], args].concat());
    let output = remove(&["dir/", "nothing", "gone"]);
    assert!(!output.status.success());
    let message = text(&output.stderr);
    assert_contains(&message, "/nothing does not exist, and was never recorded");
    // One of them does not stop the others.
    let message = text(&output.stdout);
    assert_contains(&message, "/gone is not recorded from now on.");
    assert_contains(&message, "/dir are not recorded from now on");
    let output = remove(&["gone", "dir"]);
    assert_contains(&text(&output.stdout), "/gone was already removed.");
    assert_contains(&text(&output.stdout), "/dir was already removed.");
    host.shell("bash", "trops on\necho 2 >gone\necho 1 >dir/f");
    assert_eq!(changes(&host).len(), 2);
}

const NOT_RECORDED: &str = "changed, but is not recorded any more (trops add)";

/// What `trops show` says about each command, by its line.
fn shown(host: &Host, line: &str) -> String {
    let mut records = host.logs().into_iter().flatten();
    let found = records.find(|record| match &record.details {
        Details::Command(command) => command.command == line,
        _ => false,
    });
    let id = found.expect(line).id.to_string();
    let output = trops(host, &["show", &id]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    text(&output.stdout)
}

fn not_recorded(host: &Host, line: &str) -> Vec<String> {
    let shown = shown(host, line);
    let lines = shown.lines().filter(|line| line.ends_with(NOT_RECORDED));
    lines.map(str::to_owned).collect()
}

#[test]
fn show_says_that_a_removed_file_changed() {
    for shell in SHELLS {
        let host = Host::new();
        let run = host.shell(
            shell,
            "trops on\nmkdir d e\necho 1 >f; echo 1 >d/f\n\
             trops remove --keep-records f d\n\
             echo 2 >f\ncat f\ntouch g f d/new\ncd e\necho 3 >../f\ncd ..\nrm f",
        );
        assert!(!run.err.contains("trops:"), "{}", run.err);
        let line = |name: &str| format!("{name} {NOT_RECORDED}");
        assert_contains(
            &shown(&host, "echo 2 >f"),
            &format!(" ms\n\n{}\n", line("f")),
        );
        assert_eq!(not_recorded(&host, "rm f"), [line("f")], "{shell}");
        // It is outside the directory of the command.
        let home = host.home.path().canonicalize().unwrap();
        let path = home.join("f");
        let full = line(path.to_str().unwrap());
        assert_eq!(not_recorded(&host, "echo 3 >../f"), [full], "{shell}");
        // Nothing changed, or it was still recorded.
        for unchanged in [
            "cat f",
            "echo 1 >f; echo 1 >d/f",
            "trops remove --keep-records f d",
        ] {
            let none: [String; 0] = [];
            assert_eq!(not_recorded(&host, unchanged), none, "{shell}: {unchanged}");
        }
        // The file that is recorded is there, too.
        let both = shown(&host, "touch g f d/new");
        assert_contains(&both, &line("d/new"));
        assert_contains(&both, "/g (created, ");
        assert!(!files(&host).iter().any(|file| file.path.ends_with("new")));

        // From then on, the line would not be true.
        host.shell(shell, "trops on\necho 4 >f\ntrops add f");
        assert!(not_recorded(&host, "rm f").is_empty(), "{shell}");
        assert_eq!(not_recorded(&host, "touch g f d/new"), [line("d/new")]);
    }
}

/// Only the ID and the path are kept, for the user alone, and not shared.
#[test]
fn what_is_kept_about_a_removed_file_stays_here() {
    use std::os::unix::fs::PermissionsExt;
    let place = tempfile::TempDir::new().unwrap();
    let remote = place.path().join("shared.git");
    let git = |args: &[&str]| {
        let mut git = std::process::Command::new("git");
        let output = git.arg("-C").arg(&remote).args(args).output().unwrap();
        assert!(output.status.success(), "{}", text(&output.stderr));
        text(&output.stdout)
    };
    fs::create_dir(&remote).unwrap();
    git(&["init", "-q", "--bare", "-b", "main"]);
    let (one, two) = (Host::named("host1", &remote), Host::named("host2", &remote));
    let secret = "password=hunter22hunter22";
    one.shell(
        "bash",
        &format!(
            "trops on\nmkdir d\necho 1 >private-name\ntrops remove --yes private-name d\n\
             echo private-words >private-name\ntouch d/{secret}\nrm private-name"
        ),
    );
    let id = one.logs()[0][0].id.session.clone();
    let kept = one.dir().join(format!("state/not-recorded/{id}.jsonl"));
    let mode = fs::metadata(&kept).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let kept = fs::read_to_string(kept).unwrap();
    assert_eq!(kept.lines().count(), 2, "{kept}");
    for line in kept.lines() {
        let line: serde_json::Value = serde_json::from_str(line).unwrap();
        let names: Vec<_> = line.as_object().unwrap().keys().cloned().collect();
        assert_eq!(names, ["of", "path"]);
    }

    for host in [&one, &two] {
        assert!(trops(host, &["sync"]).status.success());
    }
    let sent = git(&["log", "-p", "--all", "--name-only"]) + &git(&["log", "-p", "--all"]);
    assert_contains(&sent, "echo private-words >private-name");
    assert!(!sent.contains("not-recorded"), "{sent}");
    assert!(!sent.contains("/private-name"), "{sent}");
    // The other host has the command, but not the line.
    let line = "echo private-words >private-name";
    assert_eq!(not_recorded(&one, line).len(), 1);
    let command = one.logs().remove(0).into_iter().find(
        |record| matches!(&record.details, Details::Command(command) if command.command == line),
    );
    let there = trops(&two, &["show", &command.unwrap().id.to_string()]);
    assert_contains(&text(&there.stdout), line);
    assert!(!text(&there.stdout).contains(NOT_RECORDED));
}
