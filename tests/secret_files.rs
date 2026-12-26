//! Which files are recorded without their content.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;

use tempfile::TempDir;
use trops::secret_files::{SecretFiles, Settings};

/// A home directory and a trops directory that really exist.
struct Host {
    dir: TempDir,
}

impl Host {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        fs::create_dir_all(dir.path().join("home/.ssh")).unwrap();
        fs::create_dir_all(dir.path().join("trops")).unwrap();
        Self { dir }
    }

    /// `~/` is the home directory of this test.
    fn path(&self, text: &str) -> PathBuf {
        match text.strip_prefix("~/") {
            Some(rest) => self.dir.path().join("home").join(rest),
            None => self.dir.path().join(text),
        }
    }

    fn files(&self, add: &[&str], allow: &[&str]) -> SecretFiles {
        let list = |patterns: &[&str]| patterns.iter().map(ToString::to_string).collect();
        let settings = Settings {
            add: list(add),
            allow: list(allow),
        };
        SecretFiles::new(&self.path("home"), &self.path("trops"), &settings).unwrap()
    }

    #[track_caller]
    fn check(&self, files: &SecretFiles, path: &str, listed: bool) {
        assert_eq!(files.is_listed(&self.path(path)).unwrap(), listed, "{path}");
    }
}

fn private_key() -> String {
    format!("text before\n-----BEGIN {} KEY-----\nabc\n", "PRIVATE")
}

#[test]
fn every_group_of_the_default_list_is_left_out() {
    let host = Host::new();
    let files = host.files(&[], &[]);
    let groups: &[(&str, &[&str])] = &[
        (
            "system passwords",
            &[
                "/etc/shadow",
                "/etc/gshadow",
                "/etc/shadow-",
                "/etc/gshadow-",
                "/etc/master.passwd",
                "/etc/security/opasswd",
            ],
        ),
        (
            "archives",
            &["a.tgz", "~/b.tar.gz", "/srv/c.zip", "/srv/D.ZIP"],
        ),
        (
            "SSH",
            &[
                "/etc/ssh/ssh_host_ed25519_key",
                "~/.ssh/id_ed25519",
                "~/.ssh/work/id_rsa",
                "~/.ssh/config.old",
                "/root/.ssh/id_rsa",
            ],
        ),
        (
            "keys and key stores",
            &[
                "/srv/app/server.key",
                "/srv/app/SERVER.KEY",
                "/srv/app/server.pem",
                "/srv/app/a.p12",
                "/srv/app/a.pfx",
                "/srv/app/a.jks",
                "/srv/app/a.kdbx",
                "/etc/krb5.keytab",
                "/etc/ssl/private/server",
                "/etc/pki/tls/private/deep/server",
                "~/.gnupg/private-keys-v1.d/a",
            ],
        ),
        (
            "saved logins",
            &[
                "~/.netrc",
                "~/.pgpass",
                "~/.my.cnf",
                "~/.git-credentials",
                "/srv/app/.env",
                "/srv/app/.env.production",
                "/.env",
                "~/.aws/credentials",
                "~/.azure/tokens",
                "~/.config/gcloud/credentials.db",
                "~/.docker/config.json",
                "~/.config/containers/auth.json",
                "~/.kube/config",
                "/etc/kubernetes/admin.conf",
            ],
        ),
        (
            "history and trops itself",
            &[
                "~/.bash_history",
                "~/.zsh_history",
                "~/.local/share/fish/fish_history",
                "trops/live/k7m2q9x4.jsonl",
                "trops/config.toml",
            ],
        ),
    ];
    for (group, paths) in groups {
        for path in *paths {
            let listed = files.is_listed(&host.path(path)).unwrap();
            assert!(listed, "{group}: {path}");
        }
    }
}

#[test]
fn ordinary_files_are_recorded() {
    let host = Host::new();
    let files = host.files(&[], &[]);
    for path in [
        "/etc/hosts",
        "/etc/passwd",
        "/etc/ssh/sshd_config",
        "/etc/ssh/ssh_host_ed25519_key.pub",
        "/etc/ssl/certs/server.crt",
        "~/.ssh/config",
        "~/.ssh/known_hosts",
        "~/.ssh/authorized_keys",
        "~/.ssh/id_ed25519.pub",
        "~/.aws/config",
        "~/.bashrc",
        "/srv/app/environment",
        "/srv/app/keyboard",
        "/srv/app/credentials",
        "trops-notes/readme",
    ] {
        host.check(&files, path, false);
        assert!(!files.is_secret(&host.path(path), b"text").unwrap());
    }
}

#[test]
fn a_private_key_is_found_by_its_content() {
    let host = Host::new();
    let files = host.files(&[], &[]);
    let path = host.path("notes.txt");

    for kind in ["", "RSA ", "OPENSSH ", "ENCRYPTED "] {
        let content = private_key().replace("PRIVATE", &format!("{kind}PRIVATE"));
        assert!(files.is_secret(&path, content.as_bytes()).unwrap());
    }
    let mut binary = vec![0xff, 0x00];
    binary.extend(private_key().bytes());
    assert!(files.is_secret(&path, &binary).unwrap());

    let public = private_key().replace("PRIVATE", "PUBLIC");
    assert!(!files.is_secret(&path, public.as_bytes()).unwrap());
}

#[test]
fn a_link_does_not_get_around_the_list() {
    let host = Host::new();
    let files = host.files(&[], &[]);
    fs::write(host.path("~/.ssh/id_rsa"), "").unwrap();
    symlink(host.path("~/.ssh/id_rsa"), host.path("file-link")).unwrap();
    symlink(host.path("~/.ssh"), host.path("dir-link")).unwrap();
    // The target was deleted.
    symlink("home/.netrc", host.path("broken-link")).unwrap();
    // On macOS, `/etc` is a link itself.
    symlink("/etc", host.path("etc-link")).unwrap();

    host.check(&files, "file-link", true);
    host.check(&files, "dir-link/id_rsa", true);
    host.check(&files, "dir-link/deleted", true);
    host.check(&files, "dir-link/config", false);
    host.check(&files, "broken-link", true);
    host.check(&files, "etc-link/master.passwd", true);
    host.check(&files, "etc-link/hosts", false);
    host.check(&files, "home/../home/.ssh/id_rsa", true);
}

#[test]
fn a_listed_place_that_is_a_link_is_covered_from_both_sides() {
    let host = Host::new();
    fs::create_dir_all(host.path("dotfiles/gnupg")).unwrap();
    fs::write(host.path("dotfiles/settings"), "").unwrap();
    symlink(host.path("dotfiles/gnupg"), host.path("~/.gnupg")).unwrap();
    symlink(host.path("dotfiles/settings"), host.path(".env")).unwrap();
    let files = host.files(&[], &[]);

    host.check(&files, "~/.gnupg/key", true);
    host.check(&files, "dotfiles/gnupg/key", true);
    host.check(&files, ".env", true);
}

/// For example `/root/.ssh`, seen by another user.
#[test]
fn a_directory_that_cannot_be_entered() {
    let host = Host::new();
    let files = host.files(&[], &[]);
    let locked = host.path("locked");
    let set_mode = |mode| fs::set_permissions(&locked, fs::Permissions::from_mode(mode)).unwrap();
    fs::create_dir_all(locked.join(".ssh")).unwrap();
    set_mode(0o000);
    // The root user can enter every directory.
    let can_enter = fs::read_dir(&locked).is_ok();

    let listed = files.is_listed(&locked.join(".ssh/id_rsa"));
    let unknown = files.is_listed(&locked.join("notes.txt"));
    set_mode(0o700);

    assert!(listed.unwrap());
    // It could be a link to anything.
    assert!(unknown.is_err() || can_enter);
}

#[test]
fn settings_can_add_files() {
    let host = Host::new();
    let files = host.files(&["*.secret", "/srv/vault/", "~/logins.txt"], &[]);

    host.check(&files, "/any/where/a.secret", true);
    host.check(&files, "/srv/vault/deep/a", true);
    host.check(&files, "/srv/vault2/a", false);
    host.check(&files, "~/logins.txt", true);
    host.check(&files, "/other/logins.txt", false);
}

#[test]
fn settings_can_allow_listed_files() {
    let host = Host::new();
    let files = host.files(&["/srv/vault/"], &["*.pem", "/srv/vault/readme"]);

    host.check(&files, "/srv/app/server.pem", false);
    host.check(&files, "/srv/app/server.key", true);
    host.check(&files, "/srv/vault/readme", false);
    host.check(&files, "/srv/vault/other", true);

    // The name of the link is allowed, but not the file it leads to.
    symlink("/srv/app/server.key", host.path("link.pem")).unwrap();
    host.check(&files, "link.pem", true);
}

#[test]
fn only_a_full_path_allows_a_private_key() {
    let host = Host::new();
    let path = host.path("server.pem");
    fs::write(&path, private_key()).unwrap();
    let is_secret = |allow: &str| {
        let files = host.files(&[], &[allow]);
        files.is_secret(&path, private_key().as_bytes()).unwrap()
    };

    assert!(is_secret("*.pem"));
    assert!(is_secret("server.pem"));
    assert!(!is_secret(path.to_str().unwrap()));
}

#[test]
fn unclear_patterns_are_refused() {
    let host = Host::new();
    for pattern in ["", "some/file", "/srv/[a"] {
        let settings = Settings {
            add: vec![pattern.into()],
            allow: vec![],
        };
        let result = SecretFiles::new(&host.path("home"), &host.path("trops"), &settings);
        assert!(result.is_err(), "{pattern:?}");
    }
}

/// The same example is in the book.
#[test]
fn settings_are_read_from_toml() {
    let settings: Settings = toml::from_str(
        r#"
        add = ["*.secret", "/srv/vault/", "~/logins.txt"]
        allow = ["*.pem"]
        "#,
    )
    .unwrap();

    assert_eq!(settings.add.len(), 3);
    assert_eq!(settings.allow, ["*.pem"]);
    assert!(toml::from_str::<Settings>("alow = []").is_err());
}
