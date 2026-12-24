//! The folder in the shared branch that belongs to one user on one host.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Joins the host and the workspace. It is not allowed inside them, so two
/// different pairs never give the same folder.
const SEPARATOR: char = '+';

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "not a valid name for a host or workspace: {0:?}. Use letters, digits, '-', '_' and '.', and start with a letter or digit"
)]
pub struct InvalidName(String);

/// The name of a host or a workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Name(String);

impl FromStr for Name {
    type Err = InvalidName;

    fn from_str(text: &str) -> Result<Self, InvalidName> {
        let starts_well = text.starts_with(|first: char| first.is_ascii_alphanumeric());
        let is_allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
        // A file name can have at most 255 bytes, and two names are joined.
        if starts_well && text.len() <= 100 && text.chars().all(is_allowed) {
            Ok(Self(text.to_owned()))
        } else {
            Err(InvalidName(text.to_owned()))
        }
    }
}

impl TryFrom<String> for Name {
    type Error = InvalidName;

    fn try_from(text: String) -> Result<Self, InvalidName> {
        text.parse()
    }
}

impl AsRef<str> for Name {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<Name> for String {
    fn from(name: Name) -> Self {
        name.0
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Name {
    /// The name of this host, without its domain.
    pub fn of_this_host() -> Result<Self, InvalidName> {
        let full = nix::unistd::gethostname().unwrap_or_default();
        let full = full.to_string_lossy();
        full.split('.').next().unwrap_or_default().parse()
    }
}

/// Who a root belongs to. This is the content of `root.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Root {
    pub host: Name,
    pub user: String,
    pub workspace: Option<Name>,
}

impl Root {
    /// The name of the folder: `host1` or `host1+work`.
    pub fn folder(&self) -> String {
        match &self.workspace {
            Some(workspace) => format!("{}{SEPARATOR}{workspace}", self.host),
            None => self.host.to_string(),
        }
    }
}
