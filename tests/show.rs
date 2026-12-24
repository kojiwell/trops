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
        ("???".to_owned(), "not a valid ID"),
    ] {
        let (text, error) = trops(&host, &["show", &record]);
        assert_eq!(text, "");
        assert_contains(&error, message);
    }
}

#[test]
fn a_file_is_compared_with_its_last_copy() {
    let host = Host::new();
    let file = host.home.path().join("f");
    fs::write(&file, "a\n").unwrap();
    let diff = || trops(&host, &["diff", "f"]);
    assert_contains(&diff().1, "/f was not recorded yet. Use trops add");

    host.shell("zsh", "trops on\necho b >>f");
    assert_contains(&diff().0, "/f has not changed since 20");

    fs::write(&file, "a\nb\nc\n").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    let (text, message) = diff();
    assert_eq!(message, "");
    assert!(text.starts_with("Mode: 0644 -> 0600\n--- "), "{text}");
    assert_contains(&text, "/f (now)\n@@ -1,2 +1,3 @@\n a\n b\n+c\n");

    fs::remove_file(&file).unwrap();
    assert_contains(&diff().0, "/f was deleted since 20");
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
