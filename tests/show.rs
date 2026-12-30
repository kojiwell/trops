//! `trops show` and `trops diff`.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;

use common::{Host, TROPS, assert_contains};

fn trops(host: &Host, args: &[&str]) -> (String, String) {
    let output = host
        .command(TROPS)
        .args(args)
        .env("TZ", "Asia/Tokyo")
        .output()
        .unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (text(output.stdout), text(output.stderr))
}

/// A host where one line changed two files. The line is record 2.
fn changed() -> (Host, String) {
    let host = Host::new();
    fs::write(host.home.path().join("f"), "a\nb\nc\n").unwrap();
    let run = host.shell("zsh", "trops on\nsed s/b/x/ <f >g; cp g f\ntrops show 2");
    assert_contains(&run.out, "Command:   sed s/b/x/ <f >g; cp g f");
    let id = host.logs()[0][0].id.session.to_string();
    (host, id)
}

#[test]
fn a_command_is_shown_with_its_diffs() {
    let (host, id) = changed();
    host.command(TROPS)
        .args(["tag", "app#12", "--id", &format!("{id}-2")])
        .status()
        .unwrap();

    let (text, message) = trops(&host, &["show", &format!("{id}-2")]);

    assert_eq!(message, "");
    for part in [
        &format!("Record:    {id}-2\n"),
        " +09:00\n",
        "By:        human\n",
        "Tags:      app#12\n",
        "Exit code: 0\n",
        " ms\n",
        "/g (created, ",
        "@@ -0,0 +1,3 @@\n+a\n+x\n+c\n",
        "/f (modified, ",
        "@@ -1,3 +1,3 @@\n a\n-b\n+x\n c\n",
    ] {
        assert_contains(&text, part);
    }

    // Without a shell that is on, a number is about the last session.
    let (text, _) = trops(&host, &["show", "3"]);
    assert_contains(&text, &format!("Command:   {id}-2\n"));
    assert_contains(&text, "@@");
    let (text, _) = trops(&host, &["show", &format!("{id}-1")]);
    assert_contains(&text, "Started:   this session\n");
}

#[test]
fn json_has_the_diff_too() {
    let (host, id) = changed();
    let (json, _) = trops(&host, &["show", "--json", &format!("{id}-2")]);
    let lines: Vec<serde_json::Value> = json
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0]["kind"], "command");
    assert_eq!(lines[0].get("diff"), None);
    let of = format!("{id}-2");
    let f = lines
        .iter()
        .find(|line| line["of"] == of.as_str() && line["path"].as_str().unwrap().ends_with("/f"));
    assert_eq!(f.unwrap()["diff"], "@@ -1,3 +1,3 @@\n a\n-b\n+x\n c\n");
}

#[test]
fn a_record_that_is_not_there() {
    let (host, id) = changed();
    for (record, message) in [
        (format!("{id}-99"), "there is no record"),
        ("99".to_owned(), "there is no record"),
        ("???".to_owned(), "neither the ID of a record nor a file"),
    ] {
        let (text, error) = trops(&host, &["show", &record]);
        assert_eq!(text, "");
        assert_contains(&error, message);
    }
}

#[test]
fn what_the_last_change_did() {
    let host = Host::new();
    let file = host.home.path().join("f");
    fs::write(&file, "a\n").unwrap();
    let diff = || trops(&host, &["diff", "f"]);
    assert_contains(&diff().1, "/f was not recorded yet. Use trops add");

    host.shell("zsh", "trops on\necho b >>f");
    let (text, message) = diff();
    assert_eq!(message, "");
    assert!(text.starts_with("--- "), "{text}");
    assert_contains(&text, "/f (before the change on 20");
    assert_contains(&text, "/f (now)\n@@ -1 +1,2 @@\n a\n+b\n");

    // Then without trops.
    fs::write(&file, "a\nb\nc\n").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    let (text, message) = diff();
    assert_contains(&message, "outside trops. That part is included");
    assert!(text.starts_with("Mode: 0644 -> 0600\n--- "), "{text}");
    assert_contains(&text, "\n a\n+b\n+c\n");

    fs::write(&file, "a\n").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    let (text, message) = diff();
    assert_contains(
        &text,
        "/f is the same in both versions: before the change on 20",
    );
    assert_contains(&message, "To see its history: trops log --diff ");

    fs::remove_file(&file).unwrap();
    assert_contains(&diff().0, "/f (now, deleted)\n@@ -1 +0,0 @@\n-a\n");
}

#[test]
fn new_added_and_deleted_files() {
    let host = Host::new();
    fs::write(host.home.path().join("old"), "a\n").unwrap();
    host.shell(
        "zsh",
        "trops on\necho a >new\ntrops add old\necho x >gone; rm gone\ntouch t; echo y >t2; rm t2",
    );
    let (text, message) = trops(&host, &["diff", "new"]);
    assert_eq!(message, "");
    assert_contains(&text, "/new (no file before 20");
    assert_contains(&text, "@@ -0,0 +1 @@\n+a\n");
    let (text, message) = trops(&host, &["diff", "old"]);
    assert_contains(&text, "/old is the same in both versions: added 20");
    assert_contains(&message, "No earlier version is known");
    // An empty file is not the same as no file.
    assert_contains(&trops(&host, &["diff", "t"]).0, "/t (no file before 20");

    host.shell("zsh", "trops on\nrm new");
    let (text, message) = trops(&host, &["diff", "new"]);
    assert_eq!(message, "");
    assert_contains(&text, "/new (now, deleted)\n@@ -1 +0,0 @@\n-a\n");
}

#[test]
fn chosen_versions_are_compared() {
    let host = Host::new();
    let file = host.home.path().join("f");
    fs::write(&file, "a\n").unwrap();
    host.shell("zsh", "trops on\necho b >>f\necho c >>f");
    // The content IDs of "a\n", "a\nb\n" and "a\nb\nc\n".
    let (a, ab, abc) = ("7898192", "422c2b7", "de98044");

    let (text, message) = trops(&host, &["diff", "f", a]);
    assert_eq!(message, "");
    assert_contains(&text, &format!("/f ({a}, before 20"));
    assert_contains(&text, "/f (now)\n@@ -1 +1,3 @@\n a\n+b\n+c\n");
    let (text, _) = trops(&host, &["diff", "f", abc, ab]);
    assert_contains(&text, &format!("/f ({ab}, recorded 20"));
    assert_contains(&text, "\n b\n-c\n");
    // As a comparison with the last recorded version.
    assert_contains(&trops(&host, &["diff", "f", abc]).0, "is the same in both");
    fs::remove_file(&file).unwrap();
    assert_contains(&trops(&host, &["diff", "f", a, ab]).0, "\n a\n+b\n");

    for version in ["1234567", "g", "", "0000"] {
        let (text, message) = trops(&host, &["diff", "f", version]);
        assert_eq!(text, "");
        assert_contains(&message, &format!("there is no version {version} of "));
        assert_contains(&message, "To see its versions: trops log ");
    }
}

#[test]
fn a_version_must_be_clear() {
    let host = Host::new();
    host.shell(
        "zsh",
        "trops on\nfor i in {1..17}; do echo $i >f; trops add f; done",
    );
    let (_, message) = (0..16)
        .map(|digit| trops(&host, &["diff", "f", &format!("{digit:x}")]))
        .find(|(_, message)| message.contains("several versions"))
        .expect("17 versions have only 16 first characters");
    let choices = message.split(": ").last().unwrap();
    assert!(choices.split(", ").count() > 1, "{message}");
    assert!(
        choices.trim().split(", ").all(|id| id.len() == 7),
        "{message}"
    );
}

#[test]
fn files_without_content_are_explained() {
    let host = Host::new();
    let file = host.home.path().join(".env");
    fs::write(&file, "PASSWORD=hunter2\n").unwrap();
    host.shell("zsh", "trops on\necho a >>.env");

    let (text, message) = trops(&host, &["diff", ".env"]);
    assert_eq!(text, "");
    assert_contains(&message, "because it is on the list of secret files");

    let id = host.logs()[0][0].id.session.to_string();
    let (text, _) = trops(&host, &["show", &format!("{id}-2")]);
    assert_contains(&text, "/.env (modified, secret, ");
    assert!(!text.contains("hunter2"));
}

/// A file with the versions "a\n" and "a\nb\n", and "a\nb\nc\n" on the disk,
/// which is not recorded.
fn with_versions() -> Host {
    let host = Host::new();
    let file = host.home.path().join("f");
    fs::write(&file, "a\n").unwrap();
    host.shell("zsh", "trops on\necho b >>f");
    fs::write(&file, "a\nb\nc\n").unwrap();
    host
}

#[test]
fn a_version_of_a_file() {
    let host = with_versions();

    // Also only the start of the ID, and the version before the first record.
    for (version, content) in [("7898192", "a\n"), ("4", "a\nb\n")] {
        let (text, message) = trops(&host, &["show", "f", version]);
        assert_eq!((text.as_str(), message.as_str()), (content, ""));
    }

    // Without one, what was recorded last, and not what is there now.
    let (text, message) = trops(&host, &["show", "f"]);
    assert_eq!(text, "a\nb\n");
    assert_contains(&message, "This is version 422c2b7, recorded 20");

    host.shell("zsh", "trops on\nrm f");
    let (text, message) = trops(&host, &["show", "f"]);
    assert_eq!(text, "a\nb\nc\n");
    assert_contains(&message, "The file was deleted on 20");
    assert_contains(&message, "the last version before that: de98044");
}

#[test]
fn a_version_that_cannot_be_shown() {
    let host = with_versions();
    host.shell("zsh", "trops on\necho x >.env");

    for (args, expected) in [
        (&["show", "f", "0000"][..], "there is no version 0000 of "),
        (&["show", "f", ""], "there is no version "),
        (&["show", "g"], "g is neither the ID of a record nor a file"),
        (&["show", "g", "4"], "was not recorded yet"),
        (&["show", ".env"], "was recorded without its content"),
        (&["show", "f", "--json"], "only for a record"),
        (&["show", "f", "--output"], "only for a record"),
        (&["show", "f", "4", "--json"], "cannot be used with"),
    ] {
        let output = host.command(TROPS).args(args).output().unwrap();
        assert!(!output.status.success(), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
        assert_contains(&String::from_utf8_lossy(&output.stderr), expected);
    }
}

#[test]
fn a_version_is_the_same_byte_for_byte() {
    let host = Host::new();
    // Not UTF-8, with a control character, and without a new line at the end.
    let bytes = b"caf\xe9 \x1b[31mred\r\nend";
    fs::write(host.home.path().join("from"), bytes).unwrap();
    host.shell("zsh", "trops on\ncp from f");

    let output = host.command(TROPS).args(["show", "f"]).output().unwrap();
    assert_eq!(output.stdout, bytes);
}

#[test]
fn a_file_with_the_name_of_a_record() {
    let host = Host::new();
    host.shell("zsh", "trops on\necho a >2");

    assert_contains(&trops(&host, &["show", "2"]).0, "Command:   echo a >2");
    assert_eq!(trops(&host, &["show", "./2"]).0, "a\n");
    assert_eq!(trops(&host, &["show", "2", "7898192"]).0, "a\n");
}
