//! The trops directory, and the settings in its `config.toml`.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use serde::Deserialize;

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
    /// `$TROPS_DIR`, or `~/.local/share/trops` if it is not set.
    pub fn from_env(
        trops_dir: Option<OsString>,
        home: Option<OsString>,
    ) -> Result<Self, DirectoryError> {
        let given = |value: Option<OsString>| value.filter(|value| !value.is_empty());
        let path = given(trops_dir)
            .map(PathBuf::from)
            .or_else(|| given(home).map(|home| Path::new(&home).join(".local/share/trops")))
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

    /// Held during a sync.
    pub fn sync_lock(&self) -> PathBuf {
        self.0.join("state/sync.lock")
    }

    /// How the last sync ended.
    pub fn sync_state(&self) -> PathBuf {
        self.0.join("state/sync.json")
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

    /// Which session belongs to a session of an AI tool.
    pub fn tool_session(&self, key: &str) -> PathBuf {
        self.0.join(format!("state/tools/{key}"))
    }

    /// How far each AI session has read.
    pub fn read_state(&self) -> PathBuf {
        self.0.join("state/read")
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
    pub output: OutputSettings,
    #[serde(default)]
    pub sync: SyncSettings,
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
"#
        )
    }
}
