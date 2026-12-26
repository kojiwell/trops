//! Runs Git in the repository of trops.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use sha1::{Digest, Sha1};

use crate::config::TropsDir;
use crate::mask::mask;
use crate::root::Root;

/// The shared branch, as this host saw it last.
const UPSTREAM: &str = "refs/remotes/origin/main";
/// An empty folder has the same ID everywhere.
const NOTHING: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("cannot start git: {0}")]
    Start(io::Error),
    #[error("cannot write the attributes of the repository: {0}")]
    Attributes(io::Error),
    #[error("cannot choose the folders to check out: {0}")]
    Folders(io::Error),
    #[error("not a valid content ID in the records: {0:?}")]
    NotAnId(String),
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

    /// The content that belongs to an ID. It can come from the log of another
    /// host, so it must not be an option of Git, or the name of something else.
    pub fn content(&self, blob: &str) -> Result<Vec<u8>, GitError> {
        if blob.is_empty() || !blob.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(GitError::NotAnId(blob.to_owned()));
        }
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

    /// The address of the shared repository, if there is one.
    pub fn remote(&self) -> Result<Option<String>, GitError> {
        // Without a match, Git fails when it is asked for one key.
        let all = self.text(["config", "--local", "--list", "-z"])?;
        let mut all = all.split('\0').filter_map(|entry| entry.split_once('\n'));
        let url = all.find(|(key, _)| *key == "remote.origin.url");
        Ok(url.map(|(_, url)| url.to_owned()))
    }

    /// Like `remote`, but without starting Git, because this is asked after
    /// every command.
    pub fn is_shared(&self) -> bool {
        let config = fs::read_to_string(self.path.join(".git/config"));
        config.is_ok_and(|text| text.contains("[remote \"origin\"]"))
    }

    pub fn set_remote(&self, url: &str) -> Result<(), GitError> {
        if self.remote()?.is_some_and(|before| before != url) {
            // What the other repository had says nothing about this one.
            self.run(["update-ref", "-d", UPSTREAM])?;
        }
        for (key, value) in [
            ("remote.origin.url", url),
            ("remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"),
            // The user's own settings must not get in the way.
            ("push.gpgSign", "false"),
            ("push.followTags", "false"),
        ] {
            self.run(["config", "--local", key, value])?;
        }
        Ok(())
    }

    /// The newest commit on this host.
    pub fn head(&self) -> Result<String, GitError> {
        Ok(self.text(["rev-parse", "HEAD"])?.trim().to_owned())
    }

    /// The newest commit of the shared branch that is known here.
    pub fn upstream(&self) -> Result<Option<String>, GitError> {
        let id = self.text(["for-each-ref", "--format=%(objectname)", UPSTREAM])?;
        Ok(Some(id.trim().to_owned()).filter(|id| !id.is_empty()))
    }

    /// Changes nothing that recording uses, so no lock is needed.
    pub fn fetch(&self) -> Result<(), GitError> {
        let options = ["--quiet", "--prune", "--no-tags", "--no-recurse-submodules"];
        self.run(["fetch"].into_iter().chain(options).chain(["origin"]))?;
        Ok(())
    }

    /// Fails if another host has pushed since the last fetch.
    pub fn push(&self, commit: &str) -> Result<(), GitError> {
        let branch = format!("{commit}:refs/heads/main");
        let options = ["--quiet", "--no-recurse-submodules"];
        self.run(
            ["push"]
                .into_iter()
                .chain(options)
                .chain(["origin", &branch]),
        )?;
        Ok(())
    }

    /// Puts the commits of this host after those of the shared branch, and
    /// returns the newest commit. The caller holds the lock.
    ///
    /// Only this host writes to `own`, so there are no conflicts. This does
    /// not use `git rebase`: if that is stopped halfway, the next commits can
    /// be lost. Here, the branch moves in one step at the end.
    pub fn rebase(&self, upstream: Option<&str>, own: &[Root]) -> Result<String, GitError> {
        let head = self.head()?;
        let Some(upstream) = upstream else {
            return Ok(head);
        };
        let missing = self.text(["rev-list", "--max-count=1", upstream, "--not", &head])?;
        if missing.is_empty() {
            return Ok(head);
        }
        let new = self.replay(upstream, &head, own)?;
        self.check_out_only(own)?;
        // First the files and then the branch. If this is stopped in between,
        // the next commit has files of other hosts too. That does no harm,
        // because only the own folders of a commit are used above.
        self.run(["read-tree", "--reset", "-u", &new])?;
        self.run(["update-ref", "refs/heads/main", &new, &head])?;
        Ok(new)
    }

    /// The roots in the shared branch that were not written from here, although
    /// they have the same name. Another machine uses them.
    ///
    /// All that this host has sent is part of its own history too. So anything
    /// else in such a folder came from somewhere else.
    pub fn taken<'a>(&self, own: &'a [Root]) -> Result<Vec<&'a Root>, GitError> {
        let Some(upstream) = self.upstream()? else {
            return Ok(Vec::new());
        };
        let head = self.text(["for-each-ref", "--format=%(objectname)", "refs/heads/main"])?;
        let base = match head.trim() {
            "" => None,
            head => match self.text(["merge-base", head, &upstream]) {
                Ok(base) => Some(base.trim().to_owned()),
                // Git says nothing if there is none.
                Err(GitError::Failed { message, .. }) if message.is_empty() => None,
                Err(error) => return Err(error),
            },
        };
        let folders = || own.iter().map(Root::folder);
        let theirs = self.find(&upstream, folders())?;
        let sent = match base {
            Some(base) => self.find(&base, folders())?,
            None => vec![None; own.len()],
        };
        let roots = own.iter().zip(theirs.into_iter().zip(sent));
        let taken = roots.filter(|(_, (theirs, sent))| theirs.is_some() && theirs != sent);
        Ok(taken.map(|(root, _)| root).collect())
    }

    /// Keeps the commits up to now, also when they leave the branch.
    pub fn keep(&self, root: &Root) -> Result<(), GitError> {
        let head = self.head()?;
        let name = format!("refs/trops/kept/{}/{head}", root.folder());
        self.run(["update-ref", &name, &head])?;
        Ok(())
    }

    /// Copies every commit that is not in `upstream` yet, with its time and
    /// message. None are joined, so each version of a file stays.
    fn replay(&self, upstream: &str, head: &str, own: &[Root]) -> Result<String, GitError> {
        let list = self.run([
            "log",
            "-z",
            "--reverse",
            "--topo-order",
            "--no-color",
            "--no-show-signature",
            "--date=raw",
            "--format=tformat:%H%x00%an <%ae> %ad%x00%cn <%ce> %cd%x00%B",
            &format!("{upstream}..{head}"),
        ])?;
        let fields: Vec<&[u8]> = list.split(|byte| *byte == 0).collect();
        let commits: Vec<&[&[u8]]> = fields.chunks_exact(4).collect();
        if commits.is_empty() {
            return Ok(upstream.to_owned());
        }
        let folders: Vec<String> = own.iter().map(Root::folder).collect();
        let places = commits.iter().flat_map(|commit| {
            let id = String::from_utf8_lossy(commit[0]);
            folders.iter().map(move |folder| format!("{id}:{folder}"))
        });
        let trees = self.ids(places)?;

        const NEW: &str = "refs/trops/rebased";
        let mut script = Vec::new();
        for (index, commit) in commits.iter().enumerate() {
            let [_, author, committer, message] = commit else {
                unreachable!("each has four fields")
            };
            let mut add = |parts: &[&[u8]]| parts.iter().for_each(|part| script.extend(*part));
            add(&[b"commit ", NEW.as_bytes(), b"\nauthor ", author]);
            add(&[b"\ncommitter ", committer]);
            add(&[format!("\ndata {}\n", message.len()).as_bytes(), message]);
            if index == 0 {
                add(&[b"\nfrom ", upstream.as_bytes()]);
            }
            for (folder, tree) in folders.iter().zip(&trees[index * folders.len()..]) {
                let line = match tree {
                    Some(tree) => format!("\nM 040000 {tree} {folder}"),
                    None => format!("\nD {folder}"),
                };
                add(&[line.as_bytes()]);
            }
            add(&[b"\n\n"]);
        }
        self.run_with_input(["fast-import", "--quiet", "--force"], &script)?;
        Ok(self.text(["rev-parse", NEW])?.trim().to_owned())
    }

    /// Leaves the folders of other hosts in Git only. Their file names may not
    /// be possible here, for example if they differ only in upper case.
    pub fn check_out_only(&self, own: &[Root]) -> Result<(), GitError> {
        let folders = own.iter().map(|root| format!("/{}/\n", root.folder()));
        let info = self.path.join(".git/info");
        fs::create_dir_all(&info)
            .and_then(|()| fs::write(info.join("sparse-checkout"), folders.collect::<String>()))
            .map_err(GitError::Folders)?;
        self.run(["config", "--local", "core.sparseCheckoutCone", "false"])?;
        self.run(["config", "--local", "core.sparseCheckout", "true"])?;
        Ok(())
    }

    /// Checks out one more folder, if only some are checked out.
    pub fn include(&self, root: &Root) -> Result<(), GitError> {
        let path = self.path.join(".git/info/sparse-checkout");
        let add = || match OpenOptions::new().append(true).open(path) {
            Ok(mut file) => writeln!(file, "/{}/", root.folder()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        };
        add().map_err(GitError::Folders)
    }

    /// The folders at the top of a commit.
    pub fn folders(&self, commit: &str) -> Result<Vec<String>, GitError> {
        let names = self.text(["ls-tree", "-d", "-z", "--name-only", commit])?;
        let names = names.split('\0').filter(|name| !name.is_empty());
        Ok(names.map(str::to_owned).collect())
    }

    /// The IDs of these files or folders in a commit, if they exist.
    pub fn find(
        &self,
        commit: &str,
        places: impl Iterator<Item = String>,
    ) -> Result<Vec<Option<String>>, GitError> {
        self.ids(places.map(|place| format!("{commit}:{place}")))
    }

    fn ids(&self, names: impl Iterator<Item = String>) -> Result<Vec<Option<String>>, GitError> {
        let names: String = names.map(|name| name + "\n").collect();
        let found = self.run_with_input(
            ["cat-file", "--batch-check=%(objectname)"],
            names.as_bytes(),
        )?;
        let found = String::from_utf8_lossy(&found).into_owned();
        let found = found.lines().map(|line| {
            // The others are repeated, followed by "missing".
            let is_id = line.len() == 40 && line.bytes().all(|byte| byte.is_ascii_hexdigit());
            is_id.then(|| line.to_owned())
        });
        Ok(found.collect())
    }

    /// The size of every log in a commit.
    pub fn sizes(&self, commit: &str) -> Result<HashMap<PathBuf, u64>, GitError> {
        let logs = self.folders(commit)?;
        let logs = logs.iter().map(|folder| format!("{folder}/logs"));
        let options = ["ls-tree", "-r", "-l", "-z", commit, "--"];
        let list = self.text(options.map(str::to_owned).into_iter().chain(logs))?;
        let files = list.split('\0').filter_map(|line| {
            let (about, path) = line.split_once('\t')?;
            let size = about.split_whitespace().last()?.parse().ok()?;
            Some((PathBuf::from(path), size))
        });
        Ok(files.collect())
    }

    /// The content of every log in the newest commit, except those of `known`
    /// sessions.
    pub fn logs(&self, known: &HashSet<String>) -> Result<Vec<(PathBuf, Vec<u8>)>, GitError> {
        let places = self.folders("HEAD")?;
        let places = places.iter().map(|folder| format!("{folder}/logs"));
        let options = ["ls-tree", "-r", "-z", "HEAD", "--"];
        let list = self.text(options.map(str::to_owned).into_iter().chain(places))?;
        let mut paths = Vec::new();
        let mut ids = String::new();
        for line in list.split('\0') {
            let Some((about, path)) = line.split_once('\t') else {
                continue;
            };
            let path = PathBuf::from(path);
            let is_known = path
                .file_stem()
                .is_none_or(|name| known.contains(&*name.to_string_lossy()));
            if path.extension().is_some_and(|end| end == "jsonl") && !is_known {
                ids.extend(about.split(' ').next_back());
                ids.push('\n');
                paths.push(path);
            }
        }
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let all = self.run_with_input(["cat-file", "--batch=%(objectsize)"], ids.as_bytes())?;
        let mut rest = all.as_slice();
        let mut logs = Vec::new();
        for path in paths {
            // The size, the content, and a line end.
            let next = || {
                let end = rest.iter().position(|byte| *byte == b'\n')?;
                let size: usize = std::str::from_utf8(&rest[..end]).ok()?.parse().ok()?;
                let content = rest.get(end + 1..end + 1 + size)?;
                Some((content, rest.get(end + 2 + size..)?))
            };
            let (content, after) = next().ok_or_else(|| GitError::Failed {
                command: "cat-file".to_owned(),
                message: format!("cannot read {}", path.display()),
            })?;
            logs.push((path, content.to_owned()));
            rest = after;
        }
        Ok(logs)
    }

    /// How many lines were added below `part` of each folder at the top.
    pub fn new_lines(
        &self,
        before: Option<&str>,
        after: &str,
        part: &str,
    ) -> Result<Vec<(String, usize)>, GitError> {
        let mut added = Vec::new();
        let options = [
            "--numstat",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
        ];
        let commits = [before.unwrap_or(NOTHING), after, "--"];
        let folders = self.folders(after)?;
        let places = folders.iter().map(|folder| format!("{folder}/{part}"));
        let args = ["diff"].into_iter().chain(options).chain(commits);
        let list = self.text(args.map(str::to_owned).chain(places))?;
        for folder in folders {
            let start = format!("{folder}/");
            let lines = list.lines().filter_map(|line| {
                let mut fields = line.split('\t');
                let count: usize = fields.next()?.parse().ok()?;
                fields.nth(1)?.starts_with(&start).then_some(count)
            });
            match lines.sum() {
                0 => {}
                count => added.push((folder, count)),
            }
        }
        Ok(added)
    }

    /// Puts single objects into one file if there are more than `limit`. Keeps
    /// everything, also what is in no commit. The caller holds the lock.
    pub fn pack(&self, limit: usize) -> Result<(), GitError> {
        let count = self.text(["count-objects"])?;
        let count = count.split(' ').next().and_then(|count| count.parse().ok());
        if count.is_some_and(|count: usize| count > limit) {
            self.run(["repack", "-d", "-l", "-q"])?;
        }
        Ok(())
    }

    fn text<A: AsRef<OsStr>>(&self, args: impl IntoIterator<Item = A>) -> Result<String, GitError> {
        let output = self.run(args)?;
        Ok(String::from_utf8_lossy(&output).into_owned())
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
        let mut stdin = child.stdin.take().expect("it is a pipe");
        let output = std::thread::scope(|scope| {
            // At the same time as reading. Otherwise both sides would wait for
            // each other if there is a lot in both directions. If Git stops
            // before it has read everything, its own message says why.
            scope.spawn(move || drop(stdin.write_all(input)));
            child.wait_with_output()
        });
        let output = output.map_err(GitError::Start)?;
        if output.status.success() {
            return Ok(output.stdout);
        }
        let name = command.get_args().nth(2).unwrap_or_default();
        Err(GitError::Failed {
            command: name.to_string_lossy().into_owned(),
            // The address of a remote can contain a password.
            message: mask(String::from_utf8_lossy(&output.stderr).trim()).text,
        })
    }
}
