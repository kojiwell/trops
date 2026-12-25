//! Runs `trops setup` in a directory of its own.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;
use trops::config::Config;
use trops::root::Name;

struct Host {
    home: TempDir,
}

impl Host {
    fn new() -> Self {
        Self {
            home: TempDir::new().unwrap(),
        }
    }

    fn dir(&self) -> PathBuf {
        self.home.path().join("trops")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_trops"));
        command
            .arg("setup")
            .args(args)
            .env("HOME", self.home.path())
            .env("TROPS_DIR", self.dir());
        command
    }

    fn setup(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    /// Uses a fixed host name, so that the result does not depend on the
    /// computer that runs the test.
    fn with_host(name: &str) -> Self {
        let host = Self::new();
        fs::create_dir(host.dir()).unwrap();
        let config = Config::new_file(&name.parse().unwrap());
        fs::write(host.dir().join("config.toml"), config).unwrap();
        host
    }

    fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(self.dir().join("repo"))
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", text(&output.stderr));
        text(&output.stdout)
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[track_caller]
fn assert_ok(output: &Output) {
    assert!(output.status.success(), "{}", text(&output.stderr));
}

#[track_caller]
fn assert_refused(output: &Output, reason: &str) {
    let message = text(&output.stderr);
    assert!(!output.status.success());
    assert!(message.contains(reason), "{message}");
}

/// Every file below a directory, with its content. Leaves out `.git`, which
/// is compared by its newest commit.
fn files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.ends_with(".git") {
            continue;
        }
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            found.insert(path.clone(), fs::read(&path).unwrap());
        }
    }
    found
}

fn user() -> String {
    let output = Command::new("id").arg("-un").output().unwrap();
    text(&output.stdout).trim().to_owned()
}

#[test]
fn a_new_host_gets_the_whole_layout() {
    let host = Host::new();

    let output = host.setup(&[]);

    assert_ok(&output);
    for path in ["live", "repo", "state/read"] {
        assert!(host.dir().join(path).is_dir(), "{path}");
    }
    let name = Config::read(&host.dir().join("config.toml")).unwrap().host;
    let root = host.dir().join("repo").join(name.to_string());
    assert!(root.join("root.json").is_file());
    assert!(text(&output.stdout).contains(&name.to_string()));
    assert_eq!(host.git(&["branch", "--show-current"]), "main\n");
    assert_eq!(host.git(&["status", "--porcelain"]), "");
    let mode = fs::metadata(host.dir()).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
}

#[test]
fn the_root_is_the_host_and_the_workspace() {
    let host = Host::with_host("host1");

    assert_ok(&host.setup(&[]));
    assert_ok(&host.setup(&["--workspace", "work"]));

    assert_eq!(
        host.git(&["ls-files"]),
        "host1+work/root.json\nhost1/root.json\n"
    );
    let user = user();
    assert_eq!(
        host.git(&["show", "HEAD:host1/root.json"]),
        format!("{{\"host\":\"host1\",\"user\":\"{user}\",\"workspace\":null}}\n")
    );
    assert_eq!(
        host.git(&["show", "HEAD:host1+work/root.json"]),
        format!("{{\"host\":\"host1\",\"user\":\"{user}\",\"workspace\":\"work\"}}\n")
    );
}

#[test]
fn running_it_twice_changes_nothing() {
    let host = Host::new();
    assert_ok(&host.setup(&["--workspace", "work"]));
    fs::write(host.dir().join("live/a.jsonl"), "record").unwrap();
    let before = (
        files(&host.dir().join("live")),
        host.git(&["rev-parse", "HEAD"]),
    );
    let config = fs::read(host.dir().join("config.toml")).unwrap();

    let again = host.setup(&["--workspace", "work"]);

    assert_ok(&again);
    assert!(text(&again.stdout).contains("already set up"));
    let after = (
        files(&host.dir().join("live")),
        host.git(&["rev-parse", "HEAD"]),
    );
    assert_eq!(before, after);
    assert_eq!(fs::read(host.dir().join("config.toml")).unwrap(), config);
}

#[test]
fn an_interrupted_setup_can_be_completed() {
    let host = Host::with_host("host1");
    let root = host.dir().join("repo/host1");
    fs::create_dir_all(&root).unwrap();
    let json = format!(r#"{{"host":"host1","user":"{}","workspace":null}}"#, user());
    fs::write(root.join("root.json"), json).unwrap();

    assert_ok(&host.setup(&[]));

    assert_eq!(host.git(&["ls-files"]), "host1/root.json\n");
    assert!(host.dir().join("live").is_dir());
}

#[test]
fn names_with_a_separator_are_refused() {
    for name in ["a+b", "", "a/b", "..", "-a", "a b", "日本"] {
        let host = Host::new();
        let output = host.setup(&[&format!("--workspace={name}")]);
        assert!(!output.status.success(), "{name:?}");
        assert!(!host.dir().exists(), "{name:?}");
    }

    let host = Host::with_host("host1");
    let config = host.dir().join("config.toml");
    let changed = fs::read_to_string(&config).unwrap().replace("host1", "a+b");
    fs::write(&config, changed).unwrap();
    assert_refused(&host.setup(&[]), "not a valid name");
}

#[test]
fn a_root_of_another_user_is_refused() {
    let host = Host::with_host("host1");
    assert_ok(&host.setup(&[]));
    let root = host.dir().join("repo/host1/root.json");
    fs::write(&root, r#"{"host":"host1","user":"user2","workspace":null}"#).unwrap();
    let before = (files(&host.dir()), host.git(&["rev-parse", "HEAD"]));

    let output = host.setup(&[]);

    assert_refused(&output, "already used by user2 on host1");
    assert_refused(&output, "--workspace");
    let after = (files(&host.dir()), host.git(&["rev-parse", "HEAD"]));
    assert_eq!(after, before);
    assert_ok(&host.setup(&["--workspace", "mine"]));
}

/// `/` belongs to the root user.
#[test]
fn a_directory_of_another_user_is_refused() {
    if user() == "root" {
        return;
    }
    let output = Host::new().command(&[]).env("TROPS_DIR", "/").output();

    assert_refused(&output.unwrap(), "/ belongs to root");
}

/// For example, TROPS_DIR can still point to the files of the older trops.
#[test]
fn a_directory_with_other_files_is_left_alone() {
    let host = Host::new();
    fs::create_dir_all(host.dir().join("repo")).unwrap();
    fs::write(host.dir().join("trops.cfg"), "[work]").unwrap();
    let before = files(&host.dir());

    let output = host.setup(&[]);

    assert_refused(&output, "already holds other files");
    assert_eq!(files(&host.dir()), before);
    assert_eq!(fs::read_dir(host.dir().join("repo")).unwrap().count(), 0);
}

#[test]
fn without_trops_dir_the_home_directory_is_used() {
    let host = Host::new();

    let setup = || host.command(&[]).env_remove("TROPS_DIR").output().unwrap();
    assert_ok(&setup());

    let base = host.home.path().join(".local/share/trops");
    let dirs = || -> Vec<PathBuf> {
        let entries = fs::read_dir(&base).unwrap();
        entries.map(|entry| entry.unwrap().path()).collect()
    };
    let name = Name::of_this_host().unwrap();
    assert_eq!(dirs(), [base.join(name.as_ref())]);
    assert!(dirs()[0].join("config.toml").is_file());

    // The computer had another name before. It goes on in the same place.
    fs::rename(&dirs()[0], base.join("old-name")).unwrap();
    assert_ok(&setup());
    assert_eq!(dirs(), [base.join("old-name")]);
}

#[test]
fn a_directory_without_the_name_of_the_host_is_still_used() {
    let host = Host::new();
    let base = host.home.path().join(".local/share/trops");
    assert_ok(&host.command(&[]).env("TROPS_DIR", &base).output().unwrap());

    let output = host.command(&[]).env_remove("TROPS_DIR").output().unwrap();

    assert_ok(&output);
    let out = text(&output.stdout);
    assert!(out.contains("already set up"), "{out}");
    let name = Name::of_this_host().unwrap();
    assert!(!base.join(name.as_ref()).exists());
}

/// The user's own Git settings must not stop trops, or end up in the records.
#[test]
fn git_settings_of_the_user_do_not_matter() {
    let host = Host::new();
    let hooks = host.home.path().join("hooks");
    fs::create_dir(&hooks).unwrap();
    let hook = hooks.join("pre-commit");
    fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let settings = format!(
        "[user]\n\tname = Someone\n\temail = someone@example.com\n[commit]\n\tgpgSign = true\n[core]\n\thooksPath = {}\n",
        hooks.display()
    );
    fs::write(host.home.path().join(".gitconfig"), settings).unwrap();
    let other = host.home.path().join("other.git");

    let output = host.command(&[]).env("GIT_DIR", &other).output().unwrap();

    assert_ok(&output);
    assert!(!other.exists());
    let author = host.git(&["log", "--format=%an %ae"]);
    assert!(author.starts_with(&user()), "{author}");
    assert!(!author.contains("example.com"), "{author}");
}

#[test]
fn a_directory_inside_another_one_is_refused() {
    let host = Host::new();
    assert!(host.setup(&[]).status.success());
    let inner = host.dir().join("host2");
    let output = host.command(&[]).env("TROPS_DIR", &inner).output().unwrap();
    assert!(!output.status.success());
    let message = text(&output.stderr);
    assert!(message.contains("a trops directory itself"), "{message}");
    assert!(!inner.exists());

    // Next to each other, they are fine.
    let shared = host.home.path().join("hosts");
    for name in ["host1", "host2"] {
        let mut command = host.command(&[]);
        let output = command.env("TROPS_DIR", shared.join(name)).output();
        assert!(output.unwrap().status.success());
    }
}
