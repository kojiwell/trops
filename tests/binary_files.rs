//! Binary files: recorded without their content, unless the settings say
//! otherwise.

mod common;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;

use common::{Host, SHELLS, TROPS, assert_contains};
use trops::record::{Change, Details, FileChange, Skipped};

/// Part of the content that a script writes, so that no command line has it.
const TEXT: &str = "page-of-the-database";

fn run(host: &Host, args: &[&str]) -> (bool, String) {
    let output = host.command(TROPS).args(args).output().unwrap();
    let bytes = [output.stdout.as_slice(), &output.stderr].concat();
    (output.status.success(), String::from_utf8(bytes).unwrap())
}

#[track_caller]
fn works(host: &Host, args: &[&str]) -> String {
    let (is_success, text) = run(host, args);
    assert!(is_success, "{args:?}: {text}");
    text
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

/// The end of the path, the change, why content is missing, and whether there
/// is content before and after.
type Row = (String, Change, Option<Skipped>, bool, bool);

fn rows(host: &Host) -> Vec<Row> {
    let row = |file: FileChange| {
        let has = |state: Option<trops::record::FileState>| state.is_some_and(|s| s.blob.is_some());
        let name = file.path.rsplit('/').next().unwrap().to_owned();
        let (before, after) = (has(file.before), has(file.after));
        (name, file.change, file.skipped, before, after)
    };
    files(host).into_iter().map(row).collect()
}

fn row(name: &str, change: Change, skipped: Option<Skipped>, before: bool, after: bool) -> Row {
    (name.to_owned(), change, skipped, before, after)
}

/// Whether the text is in a version of any file, or in what trops keeps
/// besides.
fn is_kept(host: &Host, text: &str) -> bool {
    let mut git = host.command("git");
    git.arg("-C").arg(host.dir().join("repo"));
    git.args(["cat-file", "--batch-all-objects", "--batch"]);
    let output = git.output().unwrap();
    assert!(output.status.success());
    let mut grep = host.command("grep");
    grep.args(["-rqaF", text]).arg(host.dir());
    let is_in_git = output
        .stdout
        .windows(text.len())
        .any(|part| part == text.as_bytes());
    is_in_git || grep.status().unwrap().success()
}

/// With scripts that write a binary file and a text into the files that they
/// are given. The number makes each content new, with the same size.
fn prepared() -> Host {
    let host = Host::new();
    let binary = "for f; do printf 'page-of-the\\055database\\000%s\\n' $$ >\"$f\"; done\n";
    fs::write(host.home.path().join("binary.sh"), binary).unwrap();
    let text = "for f; do echo \"text $$\" >\"$f\"; done\n";
    fs::write(host.home.path().join("text.sh"), text).unwrap();
    host
}

fn set(host: &Host, settings: &str) {
    let config = host.dir().join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(&config, format!("{text}\n[binary_files]\n{settings}\n")).unwrap();
}

fn path(host: &Host, name: &str) -> PathBuf {
    host.home.path().canonicalize().unwrap().join(name)
}

#[test]
fn only_the_content_is_left_out() {
    use Change::{Created, Deleted, Modified};
    for shell in SHELLS {
        let host = prepared();
        let run = host.shell(
            shell,
            "umask 022; trops on\nsh binary.sh f\nsh binary.sh f\ntouch f\nchmod 600 f\nsh text.sh dump.sql\nrm f",
        );
        assert!(!run.err.contains("trops:"), "{}", run.err);
        let binary = || Some(Skipped::Binary);
        let expected = [
            row("f", Created, binary(), false, false),
            row("f", Modified, binary(), false, false),
            // Not for `touch`, because nothing changed.
            row("f", Modified, binary(), false, false),
            row("dump.sql", Created, None, false, true),
            row("f", Deleted, binary(), false, false),
        ];
        assert_eq!(rows(&host), expected, "{shell}");
        let last = files(&host).remove(2);
        let modes = [last.before, last.after].map(|state| state.unwrap().mode);
        assert_eq!(modes, ["0644", "0600"]);
        assert!(!is_kept(&host, TEXT), "{shell}");
    }
}

#[test]
fn the_record_and_what_the_commands_say() {
    let host = prepared();
    host.shell("zsh", "trops on\nsh binary.sh f");
    let file = files(&host).remove(0);
    let json = serde_json::to_value(&file).unwrap();
    assert_eq!(json["skipped"], "binary");

    assert_contains(&works(&host, &["log"]), "f (created, binary, ");
    assert_contains(&works(&host, &["files"]), "/f (binary)\n");
    let why = "because the file is binary";
    let show = works(&host, &["show", &file.of.unwrap().to_string()]);
    assert_contains(&show, why);
    let (is_success, diff) = run(&host, &["diff", "f"]);
    assert!(!is_success);
    assert_contains(&diff, "is binary");
}

#[test]
fn a_file_can_become_binary_and_text_again() {
    let host = prepared();
    host.shell(
        "zsh",
        "trops on\nsh text.sh f\nsh binary.sh f\nsh binary.sh f\nsh text.sh f",
    );
    let binary = || Some(Skipped::Binary);
    let expected = [
        row("f", Change::Created, None, false, true),
        // The text is worth keeping, also when it is overwritten.
        row("f", Change::Modified, binary(), true, false),
        row("f", Change::Modified, binary(), false, false),
        row("f", Change::Modified, binary(), false, true),
    ];
    assert_eq!(rows(&host), expected);
    assert!(!is_kept(&host, TEXT));
    let log = works(&host, &["log", "--diff", "f"]);
    assert!(!log.contains("outside trops"), "{log}");
    assert_contains(&log, "+text ");
}

#[test]
fn the_settings_can_allow_files_or_all() {
    let host = prepared();
    fs::create_dir(host.home.path().join("real")).unwrap();
    symlink("real", host.home.path().join("link")).unwrap();
    set(&host, "allow = [\"*.mo\", \"~/real/\"]");
    let line = "trops on\nsh binary.sh a.mo a.db link/b";
    host.shell("bash", line);
    let expected = [
        row("a.mo", Change::Created, None, false, true),
        row("a.db", Change::Created, Some(Skipped::Binary), false, false),
        row("b", Change::Created, None, false, true),
    ];
    assert_eq!(rows(&host), expected);

    let host = prepared();
    set(&host, "without_content = false");
    host.shell("bash", "trops on\nsh binary.sh f");
    assert_eq!(rows(&host), [row("f", Change::Created, None, false, true)]);
    assert!(is_kept(&host, TEXT));
}

/// Allowing a binary file says nothing about the other rules.
#[test]
fn the_other_rules_come_first() {
    let host = prepared();
    set(&host, "allow = [\"*\"]");
    fs::create_dir(host.home.path().join("quiet")).unwrap();
    works(&host, &["no-content", "add", "quiet"]);
    host.shell(
        "zsh",
        "trops on\nsh binary.sh f a.key quiet/g\nhead -c 1000001 /dev/zero >large",
    );
    let created = |name, skipped| row(name, Change::Created, skipped, false, false);
    let expected = [
        row("f", Change::Created, None, false, true),
        created("a.key", Some(Skipped::Secret)),
        created("g", Some(Skipped::NoContent)),
        created("large", Some(Skipped::TooLarge)),
    ];
    assert_eq!(rows(&host), expected);
}

#[test]
fn only_the_version_that_is_added_by_hand_has_content() {
    let host = prepared();
    let run = host.shell("zsh", "trops on\nsh binary.sh f\ntrops add f");
    assert_contains(&run.out, "/f was recorded.\n");
    assert_contains(
        &run.out,
        "Its later changes are recorded without the content, because it is binary.",
    );
    assert!(is_kept(&host, TEXT));
    let check = || run_check(&host);
    assert!(check().0);

    // The content is known, so a change outside trops is found.
    fs::write(path(&host, "f"), b"other\0").unwrap();
    let (is_same, found) = check();
    assert!(!is_same);
    assert_contains(&found, "changed (content");

    next_second();
    host.shell("zsh", "trops on\nsh text.sh g\ntrops add g\nsh binary.sh f");
    let rows = rows(&host);
    let last = row("f", Change::Modified, Some(Skipped::Binary), false, false);
    assert_eq!(rows.last(), Some(&last));

    // Nothing is said about text, or about a file that is allowed.
    let run = host.shell("zsh", "trops on\nsh text.sh h\nsh text.sh i\ntrops add h");
    assert!(!run.out.contains("later changes"), "{}", run.out);
    set(&host, "allow = [\"f\"]");
    let run = host.shell("zsh", "trops on\ntrops add f");
    assert_contains(&run.out, "/f was recorded.\n");
    assert!(!run.out.contains("later changes"), "{}", run.out);
}

fn run_check(host: &Host) -> (bool, String) {
    run(host, &["files", "--check"])
}

/// What an earlier version of trops has recorded stays.
#[test]
fn content_from_before_stays() {
    let host = prepared();
    set(&host, "without_content = false");
    host.shell("zsh", "trops on\nsh binary.sh f");
    let config = host.dir().join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(&config, text.replace("without_content = false", "")).unwrap();
    next_second();
    host.shell("zsh", "trops on\nsh binary.sh f\nrm f");
    let changes = [
        row("f", Change::Created, None, false, true),
        row("f", Change::Modified, Some(Skipped::Binary), false, false),
        row("f", Change::Deleted, Some(Skipped::Binary), false, false),
    ];
    assert_eq!(rows(&host), changes);
    assert!(is_kept(&host, TEXT));
    let log = works(&host, &["log", "f"]);
    assert!(!log.contains("outside trops"), "{log}");
}

/// The section in a new file is only a comment. It must work without the `#`.
#[test]
fn the_comment_in_a_new_file_is_right() {
    let host = Host::new();
    let config = host.dir().join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    assert!(!text.lines().any(|line| line == "[binary_files]"));
    let comment = "# [binary_files]\n# without_content = true\n# allow = []\n";
    assert_contains(&text, comment);
    let changed = "[binary_files]\nwithout_content = false\nallow = [\"*.mo\"]\n";
    fs::write(&config, text.replace(comment, changed)).unwrap();
    let settings = trops::config::Config::read(&config).unwrap().binary_files;
    assert!(!settings.without_content);
    assert_eq!(settings.allow, ["*.mo"]);
}
