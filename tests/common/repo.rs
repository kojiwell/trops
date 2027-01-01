//! What the tests of `trops remove` need: a look into the repository, and a
//! stand-in for Git that stops trops.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;
use trops::git::Repo;
use trops::record::{Details, Record};

use super::{Host, TROPS};

pub fn trops(host: &Host, args: &[&str]) -> Output {
    host.command(TROPS).args(args).output().unwrap()
}

/// It must work, and nothing may be wrong.
#[track_caller]
pub fn run(host: &Host, args: &[&str]) -> String {
    let output = trops(host, args);
    let error = text(&output.stderr);
    assert!(output.status.success(), "{args:?}: {error}");
    text(&output.stdout)
}

pub fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

pub fn git(place: &Path, args: &[&str]) -> String {
    let output = Command::new("git").current_dir(place).args(args).output();
    let output = output.unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        text(&output.stderr)
    );
    text(&output.stdout)
}

pub fn shared() -> (TempDir, PathBuf) {
    let place = TempDir::new().unwrap();
    let path = place.path().join("shared.git");
    git(
        place.path(),
        &["init", "-q", "--bare", path.to_str().unwrap()],
    );
    (place, path)
}

pub fn records(host: &Host) -> Vec<Record> {
    host.logs().into_iter().flatten().collect()
}

/// All objects of a repository as text, also those that nothing leads to.
pub fn objects(repo: &Path) -> String {
    let format = "--batch-check=%(objecttype) %(objectname)";
    let list = git(repo, &["cat-file", "--batch-all-objects", format]);
    list.lines()
        .map(|line| {
            let (kind, id) = line.split_once(' ').unwrap();
            line.to_owned()
                + "\n"
                + &git(
                    repo,
                    &["cat-file", if kind == "tree" { "-p" } else { kind }, id],
                )
        })
        .collect()
}

/// What the branch leads to.
pub fn history(repo: &Path, branch: &str) -> String {
    let ids = git(repo, &["rev-list", "--objects", branch]);
    let ids = ids.lines().map(|line| line.split(' ').next().unwrap());
    ids.map(|id| git(repo, &["cat-file", "-p", id]) + "\n")
        .collect()
}

/// All versions of files that the remaining records mention are there.
#[track_caller]
pub fn assert_complete(host: &Host) {
    let repo = Repo::new(host.dir().join("repo"));
    for record in records(host) {
        let blobs = match record.details {
            Details::File(file) => {
                let states = [file.before, file.after].into_iter().flatten();
                states.filter_map(|state| state.blob).collect()
            }
            Details::Output(output) => vec![output.blob],
            _ => Vec::new(),
        };
        for blob in blobs {
            assert!(repo.content(&blob).is_ok(), "{blob} is missing");
        }
    }
    git(&host.dir().join("repo"), &["fsck", "--strict"]);
}

/// Everything in the directory of trops, except for the locks.
pub fn snapshot(host: &Host) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    let mut directories = vec![host.dir()];
    while let Some(directory) = directories.pop() {
        for entry in fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                directories.push(path);
            } else if path.extension().is_none_or(|end| end != "lock") {
                let content = fs::read(&path).unwrap();
                found.push((path, content));
            }
        }
    }
    found.sort();
    found
}

/// Stands in for Git, and stops trops with the call of this number.
pub struct Stopper {
    place: TempDir,
}

impl Stopper {
    pub fn new() -> Self {
        let place = TempDir::new().unwrap();
        let real = Command::new("sh").args(["-c", "command -v git"]).output();
        let real = text(&real.unwrap().stdout);
        let script = format!(
            "#!/bin/sh\nif [ -n \"$ONLY\" ] && [ \"$3\" != \"$ONLY\" ]; then exec {real} \"$@\"; fi\n\
             echo >>\"$CALLS\"\nif [ $(wc -l <\"$CALLS\") -eq $STOP_AT ]; then\n\
             if [ $WHEN = slowly ]; then kill -9 $PPID; sleep 2; {real} \"$@\"; echo >\"$HOME/done\"; exit; fi\n\
             [ $WHEN = before ] || {real} \"$@\" >/dev/null\nkill -9 $PPID\nexit 1\nfi\nexec {real} \"$@\"\n",
            real = real.trim()
        );
        let path = place.path().join("git");
        fs::write(&path, script).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        Self { place }
    }

    /// Returns whether it was stopped.
    pub fn run(&self, host: &Host, args: &[&str], only: &str, at: usize, when: &str) -> bool {
        let calls = host.home.path().join("calls");
        let _ = fs::remove_file(&calls);
        let mut path = self.place.path().as_os_str().to_owned();
        path.push(":");
        path.push(std::env::var_os("PATH").unwrap());
        let mut command = host.command(TROPS);
        command.args(args).env("PATH", path).env("CALLS", calls);
        command.env("ONLY", only).env("WHEN", when);
        command.env("STOP_AT", at.to_string());
        let output = command.output().unwrap();
        let error = text(&output.stderr);
        assert!(
            output.status.success() || output.status.code().is_none(),
            "{error}"
        );
        output.status.code().is_none()
    }
}

pub fn copy_of(host: &Host) -> Host {
    let copy = Host {
        home: TempDir::new().unwrap(),
    };
    let from = host.home.path().join(".");
    let status = Command::new("cp")
        .arg("-Rp")
        .arg(from)
        .arg(copy.home.path())
        .status();
    assert!(status.unwrap().success());
    copy
}
