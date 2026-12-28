//! Decides which files are recorded without their content.
//!
//! The default list is described in the book, in "Log format and file layout".

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use regex::bytes::Regex;
use serde::{Deserialize, Serialize};

/// `~/` stands for the home directory of any user, because `sudo` can change
/// the files of others. A name without `/` is found in every directory, and a
/// `/` at the end covers everything below a directory.
const LISTED: &[&str] = &[
    // System passwords
    "/etc/{shadow,gshadow}",
    "/etc/{shadow,gshadow}-",
    "/etc/master.passwd",
    "/etc/security/opasswd",
    // SSH
    "/etc/ssh/ssh_host_*_key",
    // Keys and key stores
    "*.{key,pem,p12,pfx,jks,kdbx,keytab}",
    "/etc/ssl/private/",
    "/etc/pki/tls/private/",
    "~/.gnupg/",
    // Archives, because trops does not look for secrets in them
    "*.{tgz,zip}",
    "*.tar.gz",
    // Saved logins
    "~/.netrc",
    "~/.pgpass",
    "~/.my.cnf",
    "~/.git-credentials",
    ".env",
    ".env.*",
    "~/.aws/credentials",
    "~/.aws/cli/cache/",
    "~/.aws/sso/cache/",
    "~/.azure/",
    "~/.config/gcloud/",
    "~/.config/rclone/rclone.conf",
    "~/.terraform.d/credentials.tfrc.json",
    "~/.docker/config.json",
    "~/.config/containers/auth.json",
    "~/.config/helm/registry/config.json",
    "~/.kube/config",
    "/etc/kubernetes/*.conf",
    // Shell history, and the history of tools that work like a shell
    "~/.*_history",
    "~/.zhistory",
    "~/.histfile",
    "~/.zsh_sessions/",
    "~/.local/share/fish/fish_history",
];

const SSH: &[&str] = &["~/.ssh/"];
const SSH_PUBLIC: &[&str] = &[
    "~/.ssh/{config,known_hosts,authorized_keys}",
    "~/.ssh/**/*.pub",
];

/// The user's changes to the default list.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// More files to leave out.
    pub add: Vec<String>,
    /// Files to record although they are on the list.
    pub allow: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
#[error("not a valid file pattern: {pattern:?}: {reason}")]
pub struct InvalidPattern {
    pattern: String,
    reason: String,
}

/// The files whose content is not recorded.
#[derive(Debug, Clone)]
pub struct SecretFiles {
    listed: GlobSet,
    ssh: GlobSet,
    ssh_public: GlobSet,
    allowed: GlobSet,
    /// The part of `allowed` that names one file by its full path.
    allowed_by_path: GlobSet,
}

impl SecretFiles {
    pub fn new(home: &Path, trops_dir: &Path, settings: &Settings) -> Result<Self, InvalidPattern> {
        let mut listed = Patterns::new(home, Letters::AnyCase);
        for pattern in LISTED {
            listed.add_for_every_home(pattern)?;
        }
        for pattern in &settings.add {
            listed.add(pattern)?;
        }
        listed.add_below(trops_dir, "**")?;

        let mut ssh = Patterns::new(home, Letters::AnyCase);
        for pattern in SSH {
            ssh.add_for_every_home(pattern)?;
        }
        let mut ssh_public = Patterns::new(home, Letters::SameCase);
        for pattern in SSH_PUBLIC {
            ssh_public.add_for_every_home(pattern)?;
        }

        let mut allowed = Patterns::new(home, Letters::SameCase);
        let mut allowed_by_path = Patterns::new(home, Letters::SameCase);
        for pattern in &settings.allow {
            allowed.add(pattern)?;
            if pattern.contains('/') && !pattern.ends_with('/') && !has_wildcard(pattern) {
                allowed_by_path.add(pattern)?;
            }
        }

        Ok(Self {
            listed: listed.build()?,
            ssh: ssh.build()?,
            ssh_public: ssh_public.build()?,
            allowed: allowed.build()?,
            allowed_by_path: allowed_by_path.build()?,
        })
    }

    /// Whether the path alone says that the content must not be recorded.
    ///
    /// The file does not have to exist, because it may just have been deleted.
    /// After an error it is not known where the path leads, so the content
    /// must not be recorded either.
    pub fn is_listed(&self, path: &Path) -> io::Result<bool> {
        Ok(self.check_path(path)?.is_none())
    }

    /// Whether the content must not be recorded, judged by path and content.
    pub fn is_secret(&self, path: &Path, content: &[u8]) -> io::Result<bool> {
        let Some(real) = self.check_path(path)? else {
            return Ok(true);
        };
        // `*.pem` is allowed for the sake of public certificates, so a pattern
        // does not let private keys through. The full path of a file does.
        Ok(has_private_key(content) && !self.allowed_by_path.is_match(&real))
    }

    /// Returns where the path really leads, or nothing if it is listed.
    fn check_path(&self, path: &Path) -> io::Result<Option<PathBuf>> {
        let is_listed = |path: &Path| {
            self.listed.is_match(path)
                || (self.ssh.is_match(path) && !self.ssh_public.is_match(path))
        };
        let given = std::path::absolute(path)?;
        // The name of a link can also show that its target is a secret, such
        // as `.env` that links to `shared/settings`.
        let is_given_listed = is_listed(&given) && !self.allowed.is_match(&given);

        let real = match resolve(&given) {
            Ok(real) => real,
            // Links cannot be followed in a directory of another user, such as
            // `/root/.ssh`, but here the name is enough.
            Err(_) if is_given_listed => return Ok(None),
            Err(error) => return Err(error),
        };
        let listed = !self.allowed.is_match(&real) && (is_listed(&real) || is_given_listed);
        Ok((!listed).then_some(real))
    }
}

/// Follows all symbolic links. The last parts of the path may be missing.
pub(crate) fn resolve(path: &Path) -> io::Result<PathBuf> {
    match path.canonicalize() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        result => return result,
    }
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Ok(path.to_owned());
    };
    match path.read_link() {
        Ok(target) => resolve(&parent.join(target)),
        Err(_) => Ok(resolve(parent)?.join(name)),
    }
}

fn has_private_key(content: &[u8]) -> bool {
    static HEADER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----|---- BEGIN SSH2 [A-Z ]*PRIVATE KEY ----|PuTTY-User-Key-File-[0-9]",
        )
        .expect("the pattern is fixed and covered by tests")
    });
    HEADER.is_match(content)
}

fn has_wildcard(text: &str) -> bool {
    text.contains(['*', '?', '[', ']', '{', '}', '\\'])
}

#[derive(Clone, Copy)]
pub(crate) enum Letters {
    AnyCase,
    SameCase,
}

/// Collects patterns, and turns them into patterns for real paths.
pub(crate) struct Patterns<'a> {
    home: &'a Path,
    letters: Letters,
    /// Without duplicates, because this runs for every command.
    globs: BTreeSet<String>,
}

impl<'a> Patterns<'a> {
    pub(crate) fn new(home: &'a Path, letters: Letters) -> Self {
        Self {
            home,
            letters,
            globs: BTreeSet::new(),
        }
    }

    fn add_for_every_home(&mut self, pattern: &str) -> Result<(), InvalidPattern> {
        if let Some(below_home) = pattern.strip_prefix("~/") {
            self.globs
                .insert(format!("**/{}", with_contents(below_home)));
        }
        self.add(pattern)
    }

    pub(crate) fn add(&mut self, pattern: &str) -> Result<(), InvalidPattern> {
        let full = with_contents(pattern);
        if let Some(below_home) = full.strip_prefix("~/") {
            self.add_below(self.home, below_home)
        } else if let Some(below_root) = full.strip_prefix('/') {
            self.add_below(Path::new("/"), below_root)
        } else if !pattern.is_empty() && !pattern.contains('/') {
            self.globs.insert(format!("**/{pattern}"));
            Ok(())
        } else {
            Err(InvalidPattern {
                pattern: pattern.to_owned(),
                reason: "use a file name, or a path that starts with / or ~/".to_owned(),
            })
        }
    }

    /// Adds the pattern as it is written, and also with links followed. The
    /// second one matters when a directory on the way is a link, such as
    /// `/etc` on macOS.
    fn add_below(&mut self, directory: &Path, pattern: &str) -> Result<(), InvalidPattern> {
        let mut fixed = directory.to_owned();
        let mut rest = pattern;
        while !rest.is_empty() {
            let (part, after) = rest.split_once('/').unwrap_or((rest, ""));
            if has_wildcard(part) {
                break;
            }
            fixed.push(part);
            rest = after;
        }

        let real = resolve(&fixed).unwrap_or_else(|_| fixed.clone());
        for start in [&fixed, &real] {
            let start = start.to_str().ok_or_else(|| InvalidPattern {
                pattern: start.display().to_string(),
                reason: "the path is not valid UTF-8".to_owned(),
            })?;
            let mut glob = globset::escape(start);
            if !rest.is_empty() {
                if !glob.ends_with('/') {
                    glob.push('/');
                }
                glob.push_str(rest);
            }
            self.globs.insert(glob);
        }
        Ok(())
    }

    pub(crate) fn build(self) -> Result<GlobSet, InvalidPattern> {
        let invalid = |error: globset::Error| InvalidPattern {
            pattern: error.glob().unwrap_or_default().to_owned(),
            reason: error.kind().to_string(),
        };
        let mut set = GlobSetBuilder::new();
        for glob in &self.globs {
            let glob = GlobBuilder::new(glob)
                .literal_separator(true)
                .case_insensitive(matches!(self.letters, Letters::AnyCase))
                .build()
                .map_err(invalid)?;
            set.add(glob);
        }
        set.build().map_err(invalid)
    }
}

/// `directory/` means everything below the directory.
fn with_contents(pattern: &str) -> String {
    if pattern.ends_with('/') {
        format!("{pattern}**")
    } else {
        pattern.to_owned()
    }
}
