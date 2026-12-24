//! Runs Git in the repository of trops.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::config::TropsDir;

#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("cannot start git: {0}")]
    Start(io::Error),
    #[error("cannot write the attributes of the repository: {0}")]
    Attributes(io::Error),
    #[error("git {command} failed: {message}")]
    Failed { command: String, message: String },
}

/// Waits until no other program changes the repository, and keeps others out
/// until the result is dropped. The working tree and the index can only be
/// used by one at a time.
pub fn lock(dir: &TropsDir) -> io::Result<File> {
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(dir.repo_lock())?;
    file.lock()?;
    Ok(file)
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
            // After a commit, Git can start to tidy up in the background. With
            // Git 2.54, the next commit was sometimes lost when both ran at
            // the same time.
            ("maintenance.auto", "false"),
            ("gc.auto", "0"),
            // Files are stored exactly as they are.
            ("core.autocrlf", "false"),
            // These refuse names that are special only on other systems.
            ("core.protectNTFS", "false"),
            ("core.protectHFS", "false"),
            ("core.excludesFile", "/dev/null"),
            ("core.attributesFile", "/dev/null"),
        ] {
            self.run(["config", "--local", key, value])?;
        }
        // A recorded `.gitattributes` must not change how its neighbours are
        // stored. This file is stronger than those in the repository.
        let info = self.path.join(".git/info");
        fs::create_dir_all(&info)
            .and_then(|()| {
                let rules = "* -text -ident -filter -working-tree-encoding\n";
                fs::write(info.join("attributes"), rules)
            })
            .map_err(GitError::Attributes)
    }

    /// The ID of the content of a file that was committed.
    pub fn blob_id(&self, file: &Path) -> Result<String, GitError> {
        let mut object = OsString::from("HEAD:");
        object.push(file);
        let id = self.run([OsStr::new("rev-parse"), OsStr::new("--verify"), &object])?;
        Ok(String::from_utf8_lossy(&id).trim().to_owned())
    }

    /// The content that belongs to an ID.
    pub fn content(&self, blob: &str) -> Result<Vec<u8>, GitError> {
        self.run(["cat-file", "blob", blob])
    }

    /// Commits one file. The caller makes sure that nobody else uses the
    /// repository at the same time. Does nothing if it is already committed as it is.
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
