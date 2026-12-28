//! Versions of files in the local repository.

mod common;

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

use common::Host;
use trops::binary_files::{self, BinaryFiles};
use trops::config::TropsDir;
use trops::files::{FileError, Rules, Store, Version};
use trops::git::Repo;
use trops::no_content::NoContent;
use trops::record::Skipped;
use trops::root::Root;
use trops::secret_files::{SecretFiles, Settings};
use trops::setup::existing_root;

struct Setup {
    host: Host,
    dir: TropsDir,
    root: Root,
    rules: Rules,
}

impl Setup {
    fn new() -> Self {
        let host = Host::new();
        let dir = TropsDir::from_env(Some(host.dir().into()), None).unwrap();
        let root = existing_root(&dir, None).unwrap();
        let secret_files =
            SecretFiles::new(host.home.path(), dir.path(), &Settings::default()).unwrap();
        // These tests are about how content is stored, also that of binary files.
        let settings = binary_files::Settings {
            without_content: false,
            ..Default::default()
        };
        let binary_files = BinaryFiles::new(host.home.path(), &settings).unwrap();
        Self {
            host,
            dir,
            root,
            rules: Rules {
                secret_files,
                no_content: NoContent::default(),
                binary_files,
            },
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.host.home.path().join(name)
    }

    fn write(&self, name: &str, content: impl AsRef<[u8]>) -> PathBuf {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        path
    }

    fn try_record(&self, path: &Path) -> Result<Version, FileError> {
        Store::new(&self.dir, &self.root).record(path, &self.rules)
    }

    fn record(&self, path: &Path) -> Version {
        self.try_record(path).unwrap()
    }

    fn content(&self, version: &Version) -> Vec<u8> {
        let blob = version.state.as_ref().unwrap().blob.as_ref().unwrap();
        Repo::new(self.dir.repo()).content(blob).unwrap()
    }

    fn git(&self, args: &[&str]) -> String {
        let output = Repo::new(self.dir.repo()).run(args).unwrap();
        String::from_utf8(output).unwrap()
    }

    fn commits(&self) -> usize {
        self.git(&["log", "--format=%H"]).lines().count()
    }
}

#[test]
fn every_version_gives_back_exactly_the_same_content() {
    let setup = Setup::new();
    let all_bytes: Vec<u8> = (0..=255).collect();
    let contents: [&[u8]; 6] = [
        b"one\n",
        b"windows\r\nline\r\nends\r\n",
        b"$Id$ no line end",
        &all_bytes,
        b"",
        b"one\n",
    ];
    // This would change the content if Git followed it.
    let attributes = setup.write("app/.gitattributes", "* text eol=lf ident\n");
    setup.record(&attributes);

    let versions = contents.map(|content| setup.record(&setup.write("app/file name.txt", content)));

    for (version, content) in versions.iter().zip(contents) {
        assert_eq!(setup.content(version), content);
    }
    let id = |version: &Version| version.state.as_ref().unwrap().blob.clone();
    assert_eq!(id(&versions[0]).unwrap().len(), 40);
    assert_eq!(id(&versions[0]), id(&versions[5]));
    assert_eq!(setup.git(&["status", "--porcelain"]), "");
}

#[test]
fn the_newest_copy_is_under_the_root() {
    let setup = Setup::new();
    let path = setup.write("app/settings", "a");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();

    let version = setup.record(&path);

    let copy = setup.dir.repo().join(setup.root.folder()).join("files");
    let copy = copy.join(path.strip_prefix("/").unwrap());
    assert_eq!(fs::read(copy).unwrap(), b"a");
    assert_eq!(version.path, path);
    let state = version.state.unwrap();
    assert_eq!(state.mode, "0640");
    let user = Command::new("id").arg("-un").output().unwrap().stdout;
    assert_eq!(state.owner, String::from_utf8(user).unwrap().trim());
    assert!(!state.group.is_empty());
}

#[test]
fn nothing_is_committed_when_nothing_changed() {
    let setup = Setup::new();
    let path = setup.write("a", "same");
    let first = setup.record(&path);
    let commits = setup.commits();

    assert_eq!(setup.record(&path), first);

    assert_eq!(setup.commits(), commits);
}

#[test]
fn the_content_of_secret_files_is_not_stored() {
    let setup = Setup::new();
    let listed = setup.write("app/.env", "PASSWORD=hunter2");
    let key = format!("-----BEGIN {} KEY-----\nhunter2", "PRIVATE");
    let by_content = setup.write("notes.txt", key);
    let commits = setup.commits();

    for path in [listed, by_content] {
        let version = setup.record(&path);
        assert_eq!(version.skipped, Some(Skipped::Secret));
        let state = version.state.unwrap();
        assert_eq!(state.blob, None);
        assert_eq!(state.mode, "0644");
    }
    assert_eq!(setup.commits(), commits);
    let found = Command::new("grep")
        .args(["-r", "hunter2"])
        .arg(setup.dir.path())
        .output()
        .unwrap();
    assert!(found.stdout.is_empty());
}

#[test]
fn unusual_places() {
    let setup = Setup::new();
    for name in [
        "app/.git/config",
        "app/.gitignore",
        "app/ignored",
        "日本語 と space",
        "-dash",
        "star*[a]",
        "new\nline",
        "back\\slash",
        "git~1",
    ] {
        let content = if name.ends_with(".gitignore") {
            "*"
        } else {
            name
        };
        let version = setup.record(&setup.write(name, content));
        assert_eq!(setup.content(&version), content.as_bytes(), "{name}");
    }

    symlink(setup.path("app/ignored"), setup.path("link")).unwrap();
    let version = setup.record(&setup.path("link"));
    assert_eq!(setup.content(&version), b"app/ignored");
    assert_eq!(version.path, setup.path("link"));

    let version = setup.record(&setup.path("app/../app/ignored"));
    assert!(version.path.ends_with("app/ignored"));
    assert!(!version.path.to_str().unwrap().contains(".."));
}

#[test]
fn a_file_can_become_a_directory_and_back() {
    let setup = Setup::new();
    setup.record(&setup.write("place", "file"));
    fs::remove_file(setup.path("place")).unwrap();
    let inner = setup.record(&setup.write("place/inner", "inner"));
    assert_eq!(setup.content(&inner), b"inner");
    fs::remove_dir_all(setup.path("place")).unwrap();
    let outer = setup.record(&setup.write("place", "again"));
    assert_eq!(setup.content(&outer), b"again");
    assert_eq!(setup.content(&inner), b"inner");
    assert_eq!(setup.git(&["status", "--porcelain"]), "");
}

#[test]
fn what_is_not_a_file() {
    let setup = Setup::new();
    let missing = setup.record(&setup.path("missing"));
    assert_eq!(missing.state, None);

    let pipe = setup.path("pipe");
    assert!(
        Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success()
    );
    for path in [setup.host.home.path(), &pipe] {
        let result = setup.try_record(path);
        assert!(matches!(result, Err(FileError::NotAFile { .. })));
    }
}

#[test]
fn sessions_can_store_files_at_the_same_time() {
    const SESSIONS: usize = 6;
    const FILES: usize = 10;
    let setup = Setup::new();

    std::thread::scope(|scope| {
        for session in 0..SESSIONS {
            let setup = &setup;
            scope.spawn(move || {
                for file in 0..FILES {
                    let content = format!("{session} {file}");
                    let path = setup.write(&format!("s{session}/f{file}"), &content);
                    assert_eq!(setup.content(&setup.record(&path)), content.as_bytes());
                }
            });
        }
    });

    assert_eq!(setup.commits(), 1 + SESSIONS * FILES);
    assert_eq!(setup.git(&["status", "--porcelain"]), "");
}

/// Git answers while it is still reading, so both sides could wait for each
/// other.
#[test]
fn many_questions_at_once() {
    let setup = Setup::new();
    let repo = Repo::new(setup.dir.repo());
    let name = format!("{}/root.json", setup.root.folder());
    let found = repo.find("HEAD", std::iter::repeat_n(name, 5_000)).unwrap();
    assert_eq!(found.iter().flatten().count(), 5_000);
}
