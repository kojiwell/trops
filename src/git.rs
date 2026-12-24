//! Runs Git in the repository of trops.

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use sha1::{Digest, Sha1};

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

/// The ID that Git gives to a file with this content.
pub fn blob_id(content: &[u8]) -> String {
    let mut hash = Sha1::new();
    hash.update(format!("blob {}\0", content.len()));
    hash.update(content);
    let bytes = hash.finalize();
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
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
        self.run([
            "init",
            "--quiet",
            "--initial-branch=main",
            "--template=",
            "--object-format=sha1",
        ])?;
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

    /// The content that belongs to an ID.
    pub fn content(&self, blob: &str) -> Result<Vec<u8>, GitError> {
        self.run(["cat-file", "blob", blob])
    }

    /// Stores content without a commit, and returns its ID. Git does not remove
    /// it again, because it never tidies up this repository by itself.
    pub fn store(&self, content: &[u8]) -> Result<String, GitError> {
        let id = self.run_with_input(["hash-object", "-w", "--stdin", "--no-filters"], content)?;
        Ok(String::from_utf8_lossy(&id).trim().to_owned())
    }

    /// Commits these files, also when they were deleted. The caller makes sure
    /// that nobody else uses the repository at the same time. Does nothing if
    /// they are already committed as they are.
    pub fn commit<P: AsRef<Path>>(&self, files: &[P], message: &str) -> Result<(), GitError> {
        if files.is_empty() {
            return Ok(());
        }
        let mut list = Vec::new();
        for file in files {
            list.extend_from_slice(file.as_ref().as_os_str().as_bytes());
            list.push(0);
        }
        self.run_with_input(
            [
                "add",
                "--force",
                "--pathspec-from-file=-",
                "--pathspec-file-nul",
            ],
            &list,
        )?;
        if !self.run(["diff", "--cached", "--name-only"])?.is_empty() {
            self.run(["commit", "--quiet", &format!("--message={message}")])?;
        }
        Ok(())
    }

    /// Runs one Git command and returns what it printed.
    pub fn run<A: AsRef<OsStr>>(
        &self,
        args: impl IntoIterator<Item = A>,
    ) -> Result<Vec<u8>, GitError> {
        self.run_with_input(args, &[])
    }

    fn run_with_input<A: AsRef<OsStr>>(
        &self,
        args: impl IntoIterator<Item = A>,
        input: &[u8],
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

        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(GitError::Start)?;
        // If Git stops before it has read everything, its own message says why.
        let _ = child.stdin.take().expect("it is a pipe").write_all(input);
        let output = child.wait_with_output().map_err(GitError::Start)?;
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
