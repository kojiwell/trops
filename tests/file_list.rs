//! `trops files`: the files that were recorded.

mod common;

use std::fs;

use common::{Host, TROPS, assert_contains};

fn files(host: &Host, args: &[&str]) -> (String, String) {
    let output = host.command(TROPS).arg("files").args(args).output();
    let output = output.unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (text(output.stdout), text(output.stderr))
}

/// The number of changes and the file, without the directory of the test.
fn list(host: &Host, args: &[&str]) -> Vec<String> {
    let home = host.home.path().canonicalize().unwrap();
    let home = format!("{}/", home.display());
    let (table, _) = files(host, args);
    let lines = table.lines().skip(1);
    lines
        .map(|line| {
            let line = line.split_once(' ').unwrap().1.trim();
            line.replace(&home, "")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

#[test]
fn each_file_is_listed_once() {
    let host = Host::new();
    assert_eq!(files(&host, &[]).1, "Nothing to show.\n");
    fs::create_dir(host.home.path().join("dir")).unwrap();
    host.shell(
        "zsh",
        "trops on\necho a >f\necho a >dir/g\necho a >gone\necho b >>f\nls\nrm gone\necho A=1 >.env",
    );
    std::thread::sleep(std::time::Duration::from_millis(1100));
    host.shell("zsh", "trops on\ntrops tag app#12\necho c >>f");

    assert_eq!(
        list(&host, &[]),
        ["1 dir/g", "2 gone (deleted)", "1 .env (secret)", "3 f"]
    );
    let (table, _) = files(&host, &[]);
    assert!(table.starts_with("LAST CHANGE  CHANGES  FILE\n"), "{table}");
    assert_eq!(list(&host, &["dir"]), ["1 dir/g"]);
    // Not `dir` itself, but the start of a name is not a directory.
    assert_eq!(list(&host, &["di"]), [""; 0]);
    assert_eq!(list(&host, &["f"]), ["3 f"]);
    assert_eq!(list(&host, &["--tag", "app#12"]), ["1 f"]);
    assert_eq!(list(&host, &["--by", "ai"]), [""; 0]);
    assert_eq!(list(&host, &["--since", "1h", "f"]), ["3 f"]);

    let (json, _) = files(&host, &["--json", "f"]);
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(
        (&json["changes"], &json["change"]),
        (&3.into(), &"modified".into())
    );
}

#[test]
fn workspaces_have_their_own_files() {
    let host = Host::new();
    host.setup(&["--workspace", "work"]);
    let run = host.shell("zsh", "trops on work\necho a >f\ntrops files");
    assert_contains(&run.out, "/f\n");
    assert_eq!(files(&host, &[]).1, "Nothing to show.\n");
}
