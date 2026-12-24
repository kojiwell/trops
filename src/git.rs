//! Runs Git in the repository of trops.

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("cannot start git: {0}")]
    Start(io::Error),
    #[error("git {command} failed: {message}")]
    Failed { command: String, message: String },
}

#[derive(Debug, Clone)]
pub struct Repo {
    path: PathBuf,
}

impl Repo {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Creates the repository, or completes its settings if it exists.
    pub fn init(&self, user: &str, host: &str) -> Result<(), GitError> {
        self.run(["init", "--quiet", "--initial-branch=main", "--template="])?;
        // Commits are made in the background, so the user's own settings must
        // not stop them. The user's own email address stays out of the records.
        for (key, value) in [
            ("user.name", user),
            ("user.email", &format!("{user}@{host}")),
            ("commit.gpgSign", "false"),
            ("core.hooksPath", "/dev/null"),
            // Files are stored exactly as they are.
            ("core.autocrlf", "false"),
            ("core.excludesFile", "/dev/null"),
            ("core.attributesFile", "/dev/null"),
        ] {
            self.run(["config", "--local", key, value])?;
        }
        Ok(())
    }

    /// Commits one file. Does nothing if it is already committed as it is.
    pub fn commit(&self, file: &Path, message: &str) -> Result<(), GitError> {
        let file = file.as_os_str();
        self.run([
            OsStr::new("add"),
            OsStr::new("--force"),
            OsStr::new("--"),
            file,
        ])?;
        let staged = self.run([
            OsStr::new("diff"),
            OsStr::new("--cached"),
            OsStr::new("--name-only"),
            OsStr::new("--"),
            file,
        ])?;
        if !staged.is_empty() {
            let message = format!("--message={message}");
            self.run([
                OsStr::new("commit"),
                OsStr::new("--quiet"),
                OsStr::new(&message),
                OsStr::new("--only"),
                OsStr::new("--"),
                file,
            ])?;
        }
        Ok(())
    }

    /// Runs one Git command and returns what it printed.
    pub fn run<A: AsRef<OsStr>>(
        &self,
        args: impl IntoIterator<Item = A>,
    ) -> Result<Vec<u8>, GitError> {
        let mut command = Command::new("git");
        command.arg("-C").arg(&self.path);
        // Set when trops runs inside a Git hook. They would lead Git to
        // another repository.
        for name in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_COMMON_DIR",
            "GIT_NAMESPACE",
            "GIT_PREFIX",
        ] {
            command.env_remove(name);
        }
        // File names can contain characters that are special to Git.
        command.env("GIT_LITERAL_PATHSPECS", "1");
        command.args(args);

        let output = command.output().map_err(GitError::Start)?;
        if output.status.success() {
            return Ok(output.stdout);
        }
        let name = command.get_args().nth(2).unwrap_or_default();
        Err(GitError::Failed {
            command: name.to_string_lossy().into_owned(),
            message: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        })
    }
}
