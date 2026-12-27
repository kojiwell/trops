//! `trops no-content`: changes that are recorded without the content.

mod common;

use std::fs;
use std::io::Write;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};

use common::{Host, SHELLS, TROPS, assert_contains};
use serde_json::json;
use trops::record::{Change, Details, FileChange, Skipped};

/// It is only ever written by a script, so that no command line has it.
const TEXT: &str = "colour-of-the-source";

fn trops(host: &Host, args: &[&str]) -> Output {
    host.command(TROPS).args(args).output().unwrap()
}

fn all(output: &Output) -> String {
    let bytes = [output.stdout.as_slice(), &output.stderr].concat();
    String::from_utf8(bytes).unwrap()
}

#[track_caller]
fn works(host: &Host, args: &[&str]) -> String {
    let output = trops(host, args);
    assert!(output.status.success(), "{args:?}: {}", all(&output));
    all(&output)
}

#[track_caller]
fn fails(host: &Host, args: &[&str]) -> String {
    let output = trops(host, args);
    assert!(!output.status.success(), "{args:?}: {}", all(&output));
    all(&output)
}

fn home(host: &Host) -> PathBuf {
    host.home.path().canonicalize().unwrap()
}

/// Records of two sessions in the same second have no order.
fn next_second() {
    std::thread::sleep(std::time::Duration::from_millis(1100));
}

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

/// The end of each path, the change, and whether content was left out.
fn changes(host: &Host) -> Vec<(String, Change, bool)> {
    files(host)
        .iter()
        .map(|file| {
            let is_left_out = file.skipped == Some(Skipped::NoContent);
            let states = [&file.before, &file.after];
            let mut states = states.into_iter().flatten();
            // One of the two is not enough.
            assert_eq!(is_left_out, states.all(|state| state.blob.is_none()));
            let name = file.path.rsplit('/').next().unwrap().to_owned();
            (name, file.change, is_left_out)
        })
        .collect()
}

fn change(name: &str, change: Change, is_left_out: bool) -> (String, Change, bool) {
    (name.to_owned(), change, is_left_out)
}

/// Everything in the trops directory, with the objects of Git unpacked.
fn everything_kept(host: &Host) -> Vec<u8> {
    fn read(place: &Path, to: &mut Vec<u8>) {
        for entry in fs::read_dir(place).unwrap() {
            let path = entry.unwrap().path();
            to.extend_from_slice(path.to_str().unwrap().as_bytes());
            if path.is_dir() {
                read(&path, to);
            } else {
                to.extend(fs::read(&path).unwrap());
            }
        }
    }
    let mut kept = Vec::new();
    read(&host.dir(), &mut kept);
    let mut git = host.command("git");
    git.arg("-C").arg(host.dir().join("repo"));
    git.args(["cat-file", "--batch-all-objects", "--batch"]);
    let output = git.output().unwrap();
    assert!(output.status.success());
    kept.extend(output.stdout);
    kept
}

fn is_kept(host: &Host, text: &str) -> bool {
    let kept = everything_kept(host);
    kept.windows(text.len()).any(|part| part == text.as_bytes())
}

/// A directory with source code, and one without. The script writes the text
/// into the files that it is given.
fn prepared() -> Host {
    let host = Host::new();
    for name in ["work/app", "other"] {
        fs::create_dir_all(host.home.path().join(name)).unwrap();
    }
    // The number makes each content new, with the same size.
    let script = "text=colour-of-the\nfor f; do echo \"$text-source $$\" >\"$f\"; done\n";
    fs::write(host.home.path().join("write.sh"), script).unwrap();
    host
}

#[test]
fn only_the_content_is_left_out() {
    use Change::{Created, Deleted, Modified};
    for shell in SHELLS {
        let host = prepared();
        let run = host.shell(
            shell,
            "trops no-content add work\ntrops on\nsh write.sh work/app/f\nsh write.sh work/app/f\ntouch work/app/f\nchmod 600 work/app/f\necho 1 >other/g\nrm work/app/f",
        );
        assert!(!run.err.contains("trops:"), "{}", run.err);
        assert_contains(
            &run.out,
            "/work are recorded without the content from now on.",
        );
        let expected = [
            change("f", Created, true),
            change("f", Modified, true),
            // Not for `touch`, because nothing changed.
            change("f", Modified, true),
            change("g", Created, false),
            change("f", Deleted, true),
        ];
        assert_eq!(changes(&host), expected, "{shell}");
        let last = files(&host).remove(2);
        let modes = [last.before, last.after].map(|state| state.unwrap().mode);
        assert_eq!(modes, ["0644", "0600"]);

        assert!(!is_kept(&host, TEXT), "{shell}");
        // The search works.
        host.shell(shell, "trops on\nsh write.sh other/h");
        assert!(is_kept(&host, TEXT), "{shell}");
    }
}

#[test]
fn edits_of_an_ai_and_of_an_editor() {
    let host = prepared();
    works(&host, &["no-content", "add", "work"]);
    let path = home(&host).join("work/app/f");
    let hook = |event: &str| {
        let call = json!({
            "session_id": "d0677bb8", "cwd": home(&host), "hook_event_name": event,
            "tool_name": "Write", "tool_use_id": "1", "tool_input": {"file_path": path},
        });
        let mut command = host.command(TROPS);
        command.args(["hook", "claude-code"]).stdin(Stdio::piped());
        let mut child = command.stdout(Stdio::piped()).spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(call.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        assert_eq!(all(&output), "");
    };
    let write = |number: u32| fs::write(&path, format!("{TEXT} {number}")).unwrap();
    hook("PreToolUse");
    write(1);
    hook("PostToolUse");
    hook("PreToolUse");
    // What is kept meanwhile has no content either.
    assert!(!is_kept(&host, TEXT));
    write(2);
    hook("PostToolUse");
    // The hook was not called before.
    write(3);
    hook("PostToolUse");

    let session = host.logs()[0][0].id.session.to_string();
    for (before, number) in [(true, 0), (false, 4)] {
        if !before {
            write(number);
        }
        let mut command = host.command(TROPS);
        command.arg("record-file").env("TROPS_SESSION", &session);
        if before {
            command.arg("--before");
        }
        let output = command.arg(&path).output().unwrap();
        assert!(output.status.success(), "{}", all(&output));
    }

    let expected = [
        change("f", Change::Created, true),
        change("f", Change::Modified, true),
        change("f", Change::Modified, true),
        change("f", Change::Modified, true),
    ];
    assert_eq!(changes(&host), expected);
    assert!(!is_kept(&host, TEXT));
}

#[test]
fn links_and_similar_names() {
    let host = prepared();
    let home = home(&host);
    fs::create_dir(home.join("work2")).unwrap();
    symlink(home.join("work"), home.join("link")).unwrap();
    symlink(home.join("other/target"), home.join("work/out")).unwrap();
    works(&host, &["no-content", "add", "./work/"]);
    host.shell(
        "zsh",
        "trops on\nsh write.sh link/app/a\nsh write.sh work2/b\nsh write.sh work/out\nsh write.sh other/c",
    );
    let mut left_out: Vec<_> = changes(&host);
    left_out.retain(|(_, _, is_left_out)| *is_left_out);
    let names: Vec<_> = left_out.iter().map(|(name, ..)| name.as_str()).collect();
    assert_eq!(names, ["a", "out"]);

    // The list can also have the link.
    works(&host, &["no-content", "remove", "work"]);
    works(&host, &["no-content", "add", "link"]);
    next_second();
    host.shell("zsh", "trops on\nsh write.sh work/app/d");
    assert_eq!(
        changes(&host).last(),
        Some(&change("d", Change::Created, true))
    );
}

#[test]
fn the_list_of_directories() {
    let host = prepared();
    let home = home(&host);
    let list = || works(&host, &["no-content", "list"]);
    let work = home.join("work").display().to_string();
    let app = home.join("work/app").display().to_string();
    assert_contains(&list(), "No directory is on the list");

    works(&host, &["no-content", "add", "work", "work/app/"]);
    assert_eq!(list(), format!("{work}\n{app}\n"));
    assert_contains(&works(&host, &["no-content", "add", "work"]), "already");

    for (path, reason) in [
        ("write.sh", "is not a directory"),
        ("missing", "No such file"),
    ] {
        assert_contains(&fails(&host, &["no-content", "add", path]), reason);
    }
    let error = fails(&host, &["no-content", "remove", "other"]);
    assert_contains(&error, "/other is not on the list");

    let out = works(&host, &["no-content", "remove", &app]);
    assert_contains(&out, "still below another directory");
    // It can be gone.
    fs::rename(home.join("work"), home.join("moved")).unwrap();
    let out = works(&host, &["no-content", "remove", "work"]);
    assert_contains(&out, "with the content again");
    assert_contains(&list(), "No directory is on the list");
    fails(&host, &["no-content"]);
}

/// The content of an earlier version must not be compared with something else.
#[test]
fn a_file_that_was_recorded_before() {
    let host = prepared();
    let path = home(&host).join("work/f").display().to_string();
    host.shell("zsh", "trops on\necho 1 >work/f\necho 2 >work/f");
    works(&host, &["no-content", "add", "work"]);
    next_second();
    host.shell("zsh", "trops on\nsh write.sh work/f");
    assert!(!is_kept(&host, TEXT));
    assert_eq!(changes(&host)[2], change("f", Change::Modified, true));

    let why = "is below a directory on the list of trops no-content";
    assert_contains(&fails(&host, &["diff", &path]), why);
    let log = works(&host, &["log", "--diff", &path]);
    assert_contains(&log, "modified, no content");
    assert_contains(&log, "-1\n+2\n");
    assert!(
        !log.contains("outside trops") && !log.contains("-2\n"),
        "{log}"
    );
    assert_contains(&works(&host, &["files"]), "/work/f (no content)\n");
    let id = files(&host)[2].of.as_ref().unwrap().to_string();
    let show = works(&host, &["show", &id]);
    assert_contains(&show, "(modified, no content, ");
    assert_contains(
        &show,
        &format!("The content was not recorded, because the file {why}."),
    );
    assert!(!show.contains("@@"), "{show}");

    // With the content again, the version before is known.
    works(&host, &["no-content", "remove", "work"]);
    next_second();
    host.shell("zsh", "trops on\necho 3 >work/f");
    assert_eq!(changes(&host)[3], change("f", Change::Modified, false));
    let log = works(&host, &["log", &path]);
    assert_contains(&log, "(before, with its content)");
    assert!(!log.contains("outside trops"), "{log}");
    assert_contains(&works(&host, &["diff", &path]), "+3\n");
}

#[test]
fn a_file_that_is_added_by_hand() {
    let host = prepared();
    let path = home(&host).join("work/f").display().to_string();
    works(&host, &["no-content", "add", "work"]);
    let run = host.shell("zsh", "trops on\nsh write.sh work/f\ntrops add work/f");
    assert_contains(&run.out, "/work/f was recorded.\n");
    assert_contains(
        &run.out,
        "Its later changes are recorded without the content",
    );
    assert!(is_kept(&host, TEXT));
    let diff = works(&host, &["diff", &path]);
    assert_contains(&diff, "No earlier version is known with its content");
    assert_contains(&diff, "is the same in both versions");

    next_second();
    let later = "echo something-that-came-later >\"$1\"\n";
    fs::write(host.home.path().join("work/later.sh"), later).unwrap();
    host.shell("zsh", "trops on\nsh work/later.sh work/f");
    assert_eq!(
        changes(&host).last(),
        Some(&change("f", Change::Modified, true))
    );
    assert!(!is_kept(&host, "something-that-came-later"));
    assert_contains(
        &fails(&host, &["diff", &path]),
        "the list of trops no-content",
    );
    let log = works(&host, &["log", "--diff", &path]);
    assert!(!log.contains("outside trops"), "{log}");

    // A secret file stays without content.
    let run = host.shell("zsh", "trops on\necho a >work/.env\ntrops add work/.env");
    assert_contains(&run.out, "because it is on the list of secret files");
}

/// A newer version of trops can have more reasons.
#[test]
fn an_unknown_reason_is_read() {
    let line = r#"{"v":1,"id":"k7m2q9x4-2","time":"2026-12-24T01:02:03Z","kind":"file","actor":{"type":"human"},"tags":[],"path":"/srv/f","change":"modified","skipped":"some-reason","before":{"owner":"user1","group":"user1","mode":"0644"},"after":{"owner":"user1","group":"user1","mode":"0644"}}"#;
    let host = Host::new();
    let id = "k7m2q9x4";
    let start = format!(
        r#"{{"v":1,"id":"{id}-1","time":"2026-12-24T01:00:00Z","kind":"session","actor":{{"type":"human"}},"tags":[],"host":"host1","workspace":null,"user":"user1","parent":null}}"#
    );
    fs::write(
        host.dir().join(format!("live/{id}.jsonl")),
        format!("{start}\n{line}\n"),
    )
    .unwrap();

    let log = works(&host, &["log", "--session", id]);
    assert_contains(&log, "/srv/f (modified, some-reason, user1:user1 0644)");
    assert!(!log.contains("could not be read"), "{log}");
    let show = works(&host, &["show", &format!("{id}-2")]);
    assert_contains(
        &show,
        "\"some-reason\", which this version of trops does not know",
    );
    let record = host.logs().remove(0).remove(1);
    let skipped = Skipped::Other("some-reason".into());
    assert!(matches!(&record.details, Details::File(file) if file.skipped == Some(skipped)));
    let written: serde_json::Value = serde_json::to_value(&record).unwrap();
    assert_eq!(
        written,
        serde_json::from_str::<serde_json::Value>(line).unwrap()
    );
}

fn is_tmp(line: &str) -> bool {
    line.starts_with("/tmp")
}

/// Every system has `/tmp`.
fn temporary_place() -> tempfile::TempDir {
    tempfile::TempDir::new_in("/tmp").unwrap()
}

/// As after an update from a version without the default list.
fn with_defaults() -> Host {
    let host = Host::new();
    fs::remove_file(host.dir().join("state/content-kept.json")).unwrap();
    host
}

#[test]
fn temporary_files_are_recorded_without_the_content() {
    for shell in SHELLS {
        let host = with_defaults();
        let place = temporary_place();
        let dir = place.path().display();
        let file = place.path().join("f");
        let script = format!("echo {TEXT}-$$ >\"$1\"\n");
        fs::write(place.path().join("write.sh"), script).unwrap();
        let line = format!("sh {dir}/write.sh {dir}/f");
        let run = host.shell(shell, &format!("trops on\n{line}\n{line}\nrm {dir}/f"));
        assert!(!run.err.contains("trops:"), "{}", run.err);
        let expected = [
            change("f", Change::Created, true),
            change("f", Change::Modified, true),
            change("f", Change::Deleted, true),
        ];
        assert_eq!(changes(&host), expected, "{shell}");
        assert!(!is_kept(&host, TEXT), "{shell}");

        // The content of one version, because the user asks for it.
        fs::write(&file, TEXT).unwrap();
        host.shell(shell, &format!("trops on\ntrops add {dir}/f"));
        assert!(is_kept(&host, TEXT), "{shell}");
    }
}

#[test]
fn a_default_place_can_be_taken_off() {
    let host = with_defaults();
    let place = temporary_place();
    let real = Path::new("/tmp").canonicalize().unwrap();
    let real = real.to_str().unwrap();
    let list = || works(&host, &["no-content", "list"]);
    let edit = |number: usize| {
        next_second();
        let path = place.path().join("f");
        host.shell(
            "bash",
            &format!("trops on\necho {number} >{}", path.display()),
        );
        files(&host).pop().unwrap().skipped
    };
    assert!(list().lines().any(|line| line == "/tmp (by default)"));
    assert!(!list().contains("/dev/shm") || Path::new("/dev/shm").is_dir());
    assert_eq!(edit(1), Some(Skipped::NoContent));

    // A place below it does not change anything.
    let below = place.path().to_str().unwrap();
    let error = fails(&host, &["no-content", "remove", below]);
    assert_contains(&error, "is below a directory on it");
    assert_eq!(edit(2), Some(Skipped::NoContent));

    // By either name. A link leads from one to the other on macOS.
    for name in ["/tmp", real] {
        let out = works(&host, &["no-content", "remove", name]);
        assert_contains(&out, "with the content again");
        assert!(!list().lines().any(is_tmp), "{}", list());
        assert_eq!(edit(3), None);
        assert_contains(
            &fails(&host, &["no-content", "remove", name]),
            "is not on the list.",
        );
        // Setup does not bring it back.
        works(&host, &["setup"]);
        assert_eq!(edit(4), None);

        let out = works(&host, &["no-content", "add", name]);
        assert_contains(&out, "without the content from now on");
        assert_contains(&works(&host, &["no-content", "add", name]), "already");
        assert!(list().lines().any(|line| line == "/tmp (by default)"));
        assert_eq!(edit(5), Some(Skipped::NoContent));
    }
}

/// Someone may have added it before it was there by default.
#[test]
fn a_default_place_that_the_user_had_added() {
    let host = with_defaults();
    fs::write(
        host.dir().join("state/no-content.json"),
        r#"["/srv","/tmp"]"#,
    )
    .unwrap();
    let list = || works(&host, &["no-content", "list"]);
    assert!(list().starts_with("/srv\n/tmp\n"), "{}", list());
    assert!(!list().lines().any(|line| line == "/tmp (by default)"));
    let out = works(&host, &["no-content", "remove", "/tmp"]);
    assert_contains(&out, "with the content again");
    assert!(!list().lines().any(is_tmp), "{}", list());
    // Older versions read only this file.
    let kept = fs::read_to_string(host.dir().join("state/no-content.json")).unwrap();
    assert_eq!(kept, r#"["/srv"]"#);
}

/// Not every system has all of them.
#[test]
fn a_default_place_that_does_not_exist() {
    let host = with_defaults();
    for place in trops::no_content::DEFAULTS {
        let out = works(&host, &["no-content", "remove", place]);
        assert_contains(&out, "with the content again");
    }
    assert_contains(&works(&host, &["no-content", "list"]), "No directory");
    for place in trops::no_content::DEFAULTS {
        works(&host, &["no-content", "add", place]);
    }
}
