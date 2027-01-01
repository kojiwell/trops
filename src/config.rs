//! The trops directory, and the settings in its `config.toml`.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::binary_files;
use crate::network_disk;
use crate::record::SessionId;
use crate::root::Name;
use crate::secret_files;

/// Where everything of one user on one host is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TropsDir(PathBuf);

#[derive(Debug, thiserror::Error)]
pub enum DirectoryError {
    #[error("cannot tell where to keep the records: set TROPS_DIR or HOME")]
    Unknown,
    #[error("cannot find the current directory: {0}")]
    Current(#[from] io::Error),
}

impl TropsDir {
    /// `$TROPS_DIR`, or the directory of this host in `~/.local/share/trops` if
    /// it is not set.
    pub fn from_env(
        trops_dir: Option<OsString>,
        home: Option<OsString>,
    ) -> Result<Self, DirectoryError> {
        let given = |value: Option<OsString>| value.filter(|value| !value.is_empty());
        let path = given(trops_dir)
            .map(PathBuf::from)
            .or_else(|| {
                let base = Path::new(&given(home)?).join(".local/share/trops");
                let host = Name::of_this_host().ok();
                Some(default_path(base, host.as_ref(), network_disk::has))
            })
            .ok_or(DirectoryError::Unknown)?;
        Ok(Self(std::path::absolute(path)?))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn config(&self) -> PathBuf {
        self.0.join("config.toml")
    }

    /// Logs that are being written.
    pub fn live(&self) -> PathBuf {
        self.0.join("live")
    }

    pub fn live_log(&self, session: &SessionId) -> PathBuf {
        self.live().join(format!("{session}.jsonl"))
    }

    /// The clone of the shared branch.
    pub fn repo(&self) -> PathBuf {
        self.0.join("repo")
    }

    /// Held while a program changes the repository.
    pub fn repo_lock(&self) -> PathBuf {
        self.0.join("state/repo.lock")
    }

    /// Shared by all that record a file or an output, from the moment when they
    /// look at what may be recorded. Held alone while records are deleted.
    pub fn recording_lock(&self) -> PathBuf {
        self.0.join("state/recording.lock")
    }

    /// What was deleted from the records, or is being deleted at the moment.
    pub fn deleted(&self) -> PathBuf {
        self.0.join("state/deleted.json")
    }

    /// Held during a sync.
    pub fn sync_lock(&self) -> PathBuf {
        self.0.join("state/sync.lock")
    }

    /// How the last sync ended.
    pub fn sync_state(&self) -> PathBuf {
        self.0.join("state/sync.json")
    }

    /// The shared repositories that this host may send its records to.
    pub fn allowed(&self) -> PathBuf {
        self.0.join("state/allowed.json")
    }

    /// Its time is that of the last sync, also of one that did not work.
    pub fn sync_time(&self) -> PathBuf {
        self.0.join("state/sync.time")
    }

    /// Held by the program that waits until it can send new records.
    pub fn send_lock(&self) -> PathBuf {
        self.0.join("state/send.lock")
    }

    /// The files that are not recorded any more.
    pub fn removed(&self) -> PathBuf {
        self.0.join("state/removed.json")
    }

    /// Which commands of this session changed such files.
    pub fn not_recorded(&self, session: &SessionId) -> PathBuf {
        self.0.join(format!("state/not-recorded/{session}.jsonl"))
    }

    /// The newest recorded state of each file, a list for each workspace.
    pub fn recorded_files(&self) -> PathBuf {
        self.0.join("state/recorded-files")
    }

    /// The directories below which no content is recorded.
    pub fn no_content(&self) -> PathBuf {
        self.0.join("state/no-content.json")
    }

    /// The default ones of these that the user has taken off.
    pub fn content_kept(&self) -> PathBuf {
        self.0.join("state/content-kept.json")
    }

    /// The tags that are set in each session.
    pub fn tags_state(&self) -> PathBuf {
        self.0.join("state/tags")
    }

    pub fn tags(&self, session: &SessionId) -> PathBuf {
        self.tags_state().join(format!("{session}.json"))
    }

    /// The files that a running command may change, as they were before it.
    pub fn before(&self, session: &SessionId) -> PathBuf {
        self.0.join(format!("state/before/{session}"))
    }

    /// The files of programs that were stopped with Ctrl-Z.
    pub fn suspended(&self, session: &SessionId) -> PathBuf {
        self.0.join(format!("state/suspended/{session}.json"))
    }

    /// Captured output of a command that has not been recorded yet.
    pub fn waiting_output(&self, session: &SessionId) -> PathBuf {
        self.0.join(format!("state/output/{session}"))
    }

    /// The process of the shell that records the lines of this session.
    pub fn recording_shell(&self, session: &SessionId) -> PathBuf {
        self.0.join(format!("state/shells/{session}"))
    }

    /// Commands that `trops capture` has recorded itself.
    pub fn captured(&self, session: &SessionId) -> PathBuf {
        self.0.join(format!("state/captured/{session}"))
    }

    /// Which session belongs to a session of an AI tool.
    pub fn tool_session(&self, key: &str) -> PathBuf {
        self.0.join(format!("state/tools/{key}"))
    }

    /// The sessions that this one was started from, if they are on this host.
    pub fn started_from(&self, session: &SessionId) -> PathBuf {
        self.0.join(format!("state/started-from/{session}"))
    }

    /// The plugin for Claude Code that was in use last.
    pub fn plugin(&self) -> PathBuf {
        self.0.join("state/plugin.json")
    }

    /// The plugin for Antigravity that was in use last.
    pub fn antigravity_plugin(&self) -> PathBuf {
        self.0.join("state/plugin-antigravity.json")
    }

    /// The last notice or error from an Antigravity hook that could not be shown
    /// right away.
    pub fn antigravity_notice(&self) -> PathBuf {
        self.0.join("state/antigravity-notice.json")
    }

    /// The salted hash of the last request recorded for an Antigravity session.
    pub fn last_request(&self, session: &SessionId) -> PathBuf {
        self.0.join(format!("state/requests/{session}"))
    }

    /// How far each AI session has read.
    pub fn read_state(&self) -> PathBuf {
        self.0.join("state/read")
    }
}

/// Hosts can have the same home directory, so each one gets a directory with its
/// name. A setup that is already there goes on, wherever it is.
fn default_path(
    base: PathBuf,
    host: Option<&Name>,
    is_on_network: impl FnOnce(&Path) -> bool,
) -> PathBuf {
    let is_set_up = |path: &Path| path.join("config.toml").is_file();
    // Earlier versions did not add the name. A host without a valid name cannot
    // be set up, and setup says so.
    let Some(host) = host.filter(|_| !is_set_up(&base)) else {
        return base;
    };
    let own = base.join(host.as_ref());
    if is_set_up(&own) {
        return own;
    }
    // The name of a host can change with the network that it is in. On a network
    // disk, the directory can also belong to another host.
    let entries = fs::read_dir(&base).into_iter().flatten().flatten();
    let mut others = entries
        .map(|entry| entry.path())
        .filter(|path| is_set_up(path));
    match (others.next(), others.next()) {
        (Some(only), None) if !is_on_network(&base) => only,
        _ => own,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Written at setup, so that the root stays the same when the name of the
    /// host changes, for example on another network.
    pub host: Name,
    #[serde(default)]
    pub secret_files: secret_files::Settings,
    #[serde(default)]
    pub binary_files: binary_files::Settings,
    #[serde(default)]
    pub recorded_files: RecordedFileSettings,
    #[serde(default)]
    pub output: OutputSettings,
    #[serde(default)]
    pub sync: SyncSettings,
    #[serde(default)]
    pub tags: TagSettings,
    #[serde(default)]
    pub requests: RequestSettings,
}

/// About files that were recorded before, and that a command does not name.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RecordedFileSettings {
    /// Look at them before and after each command.
    pub check: bool,
    /// Also at those on a network disk.
    pub on_network_disks: bool,
}

impl Default for RecordedFileSettings {
    fn default() -> Self {
        Self {
            check: true,
            on_network_disks: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OutputSettings {
    /// How much of one captured output is kept.
    pub max_bytes: usize,
}

impl Default for OutputSettings {
    fn default() -> Self {
        Self {
            max_bytes: 1_000_000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SyncSettings {
    /// Sync when the log is shown, and after commands.
    pub automatic: bool,
    /// After commands, at most once in this time. If it is not set, it depends
    /// on where the shared repository is.
    pub seconds: Option<u32>,
}

impl Default for SyncSettings {
    fn default() -> Self {
        Self {
            automatic: true,
            seconds: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TagSettings {
    /// Add them to the messages of the commits with changed files, so that a
    /// Git server can link these to its issues.
    pub in_commits: bool,
}

impl Default for TagSettings {
    fn default() -> Self {
        Self { in_commits: true }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RequestSettings {
    /// Keep the first line of each request to an AI tool. A new setup writes that
    /// it is on. Without the setting it is off: whoever shared records before
    /// there were requests has not agreed to share these too.
    pub first_line: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read {}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("cannot understand {}: {source}", path.display())]
    Toml {
        path: PathBuf,
        source: Box<toml::de::Error>,
    },
}

impl Config {
    pub fn read(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Io {
            path: path.to_owned(),
            source,
        })?;
        toml::from_str(&text).map_err(|source| ConfigError::Toml {
            path: path.to_owned(),
            source: Box::new(source),
        })
    }

    /// The text of a `config.toml` with the automatic sync on or off. Everything
    /// else stays as the user wrote it. Nothing if it cannot be changed safely.
    pub fn with_automatic(text: &str, automatic: bool) -> Option<String> {
        let old: Self = toml::from_str(text).ok()?;
        if old.sync.automatic == automatic {
            return Some(text.to_owned());
        }
        let setting = format!("automatic = {automatic}");
        let lines: Vec<&str> = text.split_inclusive('\n').collect();
        let without_comment = |line: &str| line.split('#').next().unwrap_or("").trim().to_owned();
        let header = lines.iter().position(|line| {
            let line = without_comment(line);
            let name = line
                .strip_prefix('[')
                .and_then(|line| line.strip_suffix(']'));
            name.is_some_and(|name| name.trim() == "sync")
        });
        let mut new = String::with_capacity(text.len() + 100);
        if let Some(header) = header {
            let (before, section) = lines.split_at(header + 1);
            let end = section
                .iter()
                .position(|line| line.trim_start().starts_with('['));
            let section_end = end.unwrap_or(section.len());
            let is_setting = |line: &&str| {
                let line = without_comment(line);
                line.split_once('=')
                    .is_some_and(|(key, _)| key.trim() == "automatic")
            };
            let place = section[..section_end].iter().position(is_setting);
            new += &before.concat();
            if !new.ends_with('\n') {
                new.push('\n');
            }
            match place {
                Some(place) => {
                    let line = section[place];
                    let value = if automatic { "false" } else { "true" };
                    new += &section[..place].concat();
                    new += &line.replacen(value, &automatic.to_string(), 1);
                    new += &section[place + 1..].concat();
                }
                None => {
                    new += &format!("{setting}\n");
                    new += &section.concat();
                }
            }
        } else {
            new += text;
            if !new.is_empty() && !new.ends_with('\n') {
                new.push('\n');
            }
            new += &format!(
                "\n[sync]\n# Exchange records with the other hosts without trops sync.\n{setting}\n"
            );
        }
        // The file can be written in ways that this does not know.
        let mut expected = old;
        expected.sync.automatic = automatic;
        (toml::from_str::<Self>(&new).ok()? == expected).then_some(new)
    }

    /// The text of a new `config.toml`.
    pub fn new_file(host: &Name) -> String {
        format!(
            r#"# Settings of trops on this host.

# The name of this host in the records. It is part of the folder name in the
# shared branch, so changing it starts a new folder at the next setup.
host = "{host}"

[secret_files]
# More files to record without their content, such as "*.secret" or "/srv/vault/".
add = []
# Files to record although they are on the default list, such as "*.pem".
allow = []

# Binary files, such as packages and databases, are recorded without their
# content. "allow" names those to record with it, such as "*.mo" or
# "/srv/some-tool/small.db". To change this, remove the # in front of the three
# lines. Versions up to 1.0.0-alpha.11 do not know them.
# [binary_files]
# without_content = true
# allow = []

# Files that were recorded before are looked at around each command, also if it
# does not name them, to find what a script changes. Not on network disks, where
# this can be slow. To change this, remove the # in front of the three lines.
# Versions up to 1.0.0-alpha.20 do not know them.
# [recorded_files]
# check = true
# on_network_disks = false

[output]
# How much of one captured output is kept. A longer one loses its middle.
max_bytes = 1000000

[sync]
# If there is a shared repository, sync when `trops log` is run, and in the
# background after commands were recorded.
automatic = true
# After commands, at most once in this many seconds. Without this line, it is
# 300, or 5 if the shared repository is a folder, for example on NFS.
# seconds = 300

# The tags are added to the messages of the commits with changed files, so that
# a Git server can link them to its issues. To turn this off, remove the # in
# front of both lines. Versions up to 1.0.0-alpha.9 do not know them.
# [tags]
# in_commits = false

[requests]
# Keep the first line of each request to an AI tool, so that you can find it
# again. Passwords and tokens in it are masked, but not every one is found, and
# others can read it if you share your records. With false, only the time is
# kept. Versions up to 1.0.0-alpha.16 do not know this section.
first_line = true
"#
        )
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn the_automatic_sync_is_changed_and_nothing_else() {
        let new = Config::new_file(&"host1".parse().unwrap());
        let off = Config::with_automatic(&new, false).unwrap();
        assert_eq!(off, new.replace("automatic = true", "automatic = false"));
        assert_eq!(Config::with_automatic(&off, true).unwrap(), new);
        assert_eq!(Config::with_automatic(&off, false).unwrap(), off);

        let host = "host = \"host1\"\n";
        let none = "\n[sync]\n# Exchange records with the other hosts without trops sync.\nautomatic = false\n";
        for (before, after) in [
            // From before there was such a section.
            (host.to_owned(), format!("{host}{none}")),
            (host.trim_end().into(), format!("{host}{none}")),
            (
                format!(
                    "{host}[sync]\n# automatic = true\nseconds = 9\n[tags]\nin_commits = false\n"
                ),
                format!(
                    "{host}[sync]\nautomatic = false\n# automatic = true\nseconds = 9\n[tags]\nin_commits = false\n"
                ),
            ),
            (
                format!("{host}[ sync ] # a\nseconds = 9 # true\n  automatic=true # b true\n"),
                format!("{host}[ sync ] # a\nseconds = 9 # true\n  automatic=false # b true\n"),
            ),
            (
                format!("{host}[sync]"),
                format!("{host}[sync]\nautomatic = false\n"),
            ),
            (
                format!("{host}[sync]\r\nautomatic = true\r\n"),
                format!("{host}[sync]\r\nautomatic = false\r\n"),
            ),
            // All of it is a comment.
            (
                format!("{host}# [sync]\n# automatic = true\n"),
                format!("{host}# [sync]\n# automatic = true\n{none}"),
            ),
        ] {
            assert_eq!(Config::with_automatic(&before, false).unwrap(), after);
            // It is on without the setting.
            assert_eq!(Config::with_automatic(&before, true).unwrap(), before);
        }
        // Valid, but not written line by line.
        for odd in ["sync = { automatic = true }\n", "sync.automatic = true\n"] {
            let text = format!("{host}{odd}");
            assert!(toml::from_str::<Config>(&text).is_ok());
            assert_eq!(Config::with_automatic(&text, false), None);
        }
        assert_eq!(Config::with_automatic("host = ", false), None);
    }

    /// Which directory `host1` uses if these are set up. An empty name stands
    /// for the one that holds the others.
    fn choice(set_up: &[&str], is_on_network: bool) -> String {
        let home = TempDir::new().unwrap();
        let base = home.path().join("trops");
        for name in set_up {
            fs::create_dir_all(base.join(name)).unwrap();
            fs::write(base.join(name).join("config.toml"), "").unwrap();
        }
        let host = "host1".parse().unwrap();
        let path = default_path(base.clone(), Some(&host), |_| is_on_network);
        path.strip_prefix(&base).unwrap().display().to_string()
    }

    #[test]
    fn each_host_gets_a_directory_with_its_name() {
        for is_on_network in [false, true] {
            assert_eq!(choice(&[], is_on_network), "host1");
            assert_eq!(choice(&["host1"], is_on_network), "host1");
            assert_eq!(choice(&["host1", "host2"], is_on_network), "host1");
            assert_eq!(choice(&["host2", "host3"], is_on_network), "host1");
        }
    }

    #[test]
    fn a_setup_of_an_earlier_version_goes_on() {
        for is_on_network in [false, true] {
            assert_eq!(choice(&[""], is_on_network), "");
            assert_eq!(choice(&["", "host1"], is_on_network), "");
        }
    }

    #[test]
    fn a_host_with_a_new_name_goes_on_with_its_directory() {
        assert_eq!(choice(&["old-name"], false), "old-name");
        // It can be that of another host.
        assert_eq!(choice(&["host2"], true), "host1");
    }

    #[test]
    fn other_files_are_not_taken_for_a_setup() {
        let home = TempDir::new().unwrap();
        let base = home.path().to_owned();
        fs::create_dir(base.join("something")).unwrap();
        fs::write(base.join("a-file"), "").unwrap();
        let host = "host1".parse().unwrap();
        let path = default_path(base.clone(), Some(&host), |_| false);
        assert_eq!(path, base.join("host1"));
        assert_eq!(default_path(base.clone(), None, |_| false), base);
    }
}
