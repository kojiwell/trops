//! `trops files`: the files that were recorded.

mod common;

use std::fs;

use common::{Host, TROPS, assert_contains, without_time};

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
            let line = without_time(line);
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
    host.shell("zsh", "trops on\ntrops tag app#12\necho c >>f");

    let all = ["1 dir/g", "2 gone (deleted)", "1 .env (secret)", "3 f"];
    assert_eq!(list(&host, &["--all"]), all);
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
fn files_that_are_gone_or_have_no_content_are_left_out() {
    let host = Host::new();
    let home = host.home.path().canonicalize().unwrap();
    fs::create_dir(home.join("work")).unwrap();
    host.shell(
        "zsh",
        "trops no-content add work\ntrops on\necho a >f\necho A=1 >.env\necho a >gone\necho a >old",
    );
    host.shell("zsh", "trops on\nrm gone\ntrops remove --keep-records old");
    // Nothing to say as long as nothing is left out.
    assert_eq!(files(&host, &["f"]).1, "");

    // A file without content counts as such, also if it is gone.
    host.shell("zsh", "trops on\necho a >work/a\necho a >work/b\nrm work/b");
    assert_eq!(list(&host, &[]), ["1 f", "1 .env (secret)"]);
    let message = "4 files are not shown (2 no content, 1 deleted, 1 not recorded any more). \
                   Use --all to see them.\n";
    assert_eq!(files(&host, &[]).1, message);
    for all in ["-a", "--all"] {
        assert_eq!(list(&host, &[all]).len(), 6);
        assert_eq!(files(&host, &[all]).1, "");
    }
    let (json, said) = files(&host, &["--json"]);
    assert_eq!((json.lines().count(), said.as_str()), (2, message));
    assert_eq!(files(&host, &["--json", "-a"]).0.lines().count(), 6);

    // All below a directory are left out, but not a file that is named itself.
    let (table, said) = files(&host, &["work"]);
    assert_eq!(table, "");
    assert_eq!(
        said,
        "2 files are not shown (2 no content). Use --all to see them.\n"
    );
    assert_eq!(list(&host, &["work/a"]), ["1 work/a (no content)"]);
    assert_eq!(list(&host, &["gone"]), ["2 gone (deleted)"]);
    assert_eq!(list(&host, &["old"]), ["1 old (not recorded any more)"]);
    assert_eq!(files(&host, &["--by", "ai"]).1, "Nothing to show.\n");
}

#[test]
fn workspaces_have_their_own_files() {
    let host = Host::new();
    host.setup(&["--workspace", "work"]);
    let run = host.shell("zsh", "trops on work\necho a >f\ntrops files");
    assert_contains(&run.out, "/f\n");
    assert_eq!(files(&host, &[]).1, "Nothing to show.\n");
}
