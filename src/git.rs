//! Runs Git in the repository of trops.

use std::collections::{BTreeSet, HashMap, HashSet};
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

/// The shared branch, as this host saw it last. It has this name whatever the
/// branch is called in the shared repository.
const UPSTREAM: &str = "refs/remotes/origin/main";
/// A branch that is looked at before this host changes to it.
const NEXT: &str = "refs/trops/next";
/// The branch that is shared if no other one was chosen.
const USUAL_BRANCH: &str = "main";
/// An empty folder has the same ID everywhere.
const NOTHING: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("cannot start git: {0}")]
    Start(io::Error),
    #[error("cannot write the attributes of the repository: {0}")]
    Attributes(io::Error),
    #[error("cannot write the settings of the repository: {0}")]
    Settings(io::Error),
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

/// Whether Git accepts this as the name of a branch.
pub fn is_branch_name(name: &str) -> Result<bool, GitError> {
    // These would be mixed up with an option, or with other names of Git.
    if name.starts_with('-') || name.starts_with("refs/") || name == "HEAD" {
        return Ok(false);
    }
    let mut command = Command::new("git");
    command.args(["check-ref-format", &format!("refs/heads/{name}")]);
    let output = command.output().map_err(GitError::Start)?;
    Ok(output.status.success())
}

/// Where the commits are kept that this host had when it changed to another
/// branch, for each root.
fn left(root: &Root) -> String {
    format!("refs/trops/left/{}", root.folder())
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
        self.include(files)?;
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
        self.setting("remote.origin.url")
    }

    /// The branch of the shared repository that has the records.
    pub fn branch(&self) -> Result<String, GitError> {
        let chosen = self.setting("trops.branch")?;
        Ok(chosen.unwrap_or_else(|| USUAL_BRANCH.to_owned()))
    }

    fn setting(&self, name: &str) -> Result<Option<String>, GitError> {
        // Without a match, Git fails when it is asked for one key.
        let all = self.text(["config", "--local", "--list", "-z"])?;
        let mut all = all.split('\0').filter_map(|entry| entry.split_once('\n'));
        let found = all.find(|(key, _)| *key == name);
        Ok(found.map(|(_, value)| value.to_owned()))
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
        self.share(url, &self.branch()?)
    }

    /// Changes to another branch, which can be in another repository. `commit`
    /// is the newest one there, if it is known. The caller holds the lock, and
    /// makes sure that no sync is running.
    ///
    /// If this is stopped in between, the old branch is still in use, and the
    /// next sync works as usual.
    pub fn change_branch(
        &self,
        url: &str,
        branch: &str,
        commit: Option<&str>,
        own: &[Root],
    ) -> Result<(), GitError> {
        if self.remote()?.is_some() {
            self.leave_others(own)?;
        }
        self.run(["update-ref", "-d", UPSTREAM])?;
        self.share(url, branch)?;
        if let Some(commit) = commit {
            self.run(["update-ref", UPSTREAM, commit])?;
        }
        Ok(())
    }

    /// Changes all of these settings in one step. Otherwise, records could go
    /// to the new branch of the old repository.
    fn share(&self, url: &str, branch: &str) -> Result<(), GitError> {
        let config = self.path.join(".git/config");
        let new = self.path.join(".git/config.new");
        fs::copy(&config, &new).map_err(GitError::Settings)?;
        let fetch = format!("+refs/heads/{branch}:{UPSTREAM}");
        for (key, value) in [
            ("remote.origin.url", url),
            ("remote.origin.fetch", &fetch),
            ("trops.branch", branch),
            // The user's own settings must not get in the way.
            ("push.gpgSign", "false"),
            ("push.followTags", "false"),
        ] {
            let args = ["config", "--file", ".git/config.new", key, value];
            self.run(args)?;
        }
        fs::rename(&new, &config).map_err(GitError::Settings)
    }

    /// Makes a history that has only the folders of this host, with all of its
    /// commits. What other hosts sent to one branch must not get into another.
    fn leave_others(&self, own: &[Root]) -> Result<(), GitError> {
        let Some(head) = self.id_of("refs/heads/main")? else {
            return Ok(());
        };
        // Tells later that the folders in the old branch are from this host.
        for root in own {
            let name = format!("{}/{head}", left(root));
            self.run(["update-ref", &name, &head])?;
        }
        let new = if own.is_empty() {
            None
        } else {
            self.replay(None, &head, own)?
        };
        // First the branch and then the files, unlike in `rebase`. Otherwise,
        // the next commit could take away the folders of the other hosts.
        match new {
            Some(new) => {
                self.check_out_only(own)?;
                self.run(["update-ref", "refs/heads/main", &new, &head])?;
                self.run(["read-tree", "--reset", "-u", &new])?;
            }
            None => {
                self.run(["update-ref", "-d", "refs/heads/main", &head])?;
                self.run(["read-tree", "--empty"])?;
            }
        }
        Ok(())
    }

    /// The newest commit on this host.
    pub fn head(&self) -> Result<String, GitError> {
        Ok(self.text(["rev-parse", "HEAD"])?.trim().to_owned())
    }

    /// The newest commit of the shared branch that is known here.
    pub fn upstream(&self) -> Result<Option<String>, GitError> {
        self.id_of(UPSTREAM)
    }

    fn id_of(&self, name: &str) -> Result<Option<String>, GitError> {
        let id = self.text(["for-each-ref", "--format=%(objectname)", name])?;
        Ok(Some(id.trim().to_owned()).filter(|id| !id.is_empty()))
    }

    /// Changes nothing that recording uses, so no lock is needed.
    pub fn fetch(&self) -> Result<(), GitError> {
        self.fetch_branch("origin", &self.branch()?, UPSTREAM)
    }

    /// Fetches a branch that this host does not use yet, and returns its newest
    /// commit, if there is such a branch.
    pub fn fetch_other(&self, url: &str, branch: &str) -> Result<Option<String>, GitError> {
        self.fetch_branch(url, branch, NEXT)?;
        let commit = self.id_of(NEXT)?;
        self.run(["update-ref", "-d", NEXT])?;
        Ok(commit)
    }

    /// Afterwards, `to` is the newest commit, or missing if the branch is.
    fn fetch_branch(&self, from: &str, branch: &str, to: &str) -> Result<(), GitError> {
        let name = format!("refs/heads/{branch}");
        let what = format!("+{name}:{to}");
        let options = [
            "--quiet",
            "--no-tags",
            "--no-recurse-submodules",
            // The settings may ask for more.
            "--refmap=",
        ];
        let args = ["fetch"].into_iter().chain(options);
        let args: Vec<&str> = args.chain(["--", from, &what]).collect();
        let Err(error) = self.run(&args) else {
            return Ok(());
        };
        // It also fails if there is no such branch, which is fine. In every
        // language, the message has the name then. Otherwise, asking again could
        // ask for a password again.
        if !matches!(&error, GitError::Failed { message, .. } if message.contains(&name)) {
            return Err(error);
        }
        let Ok(found) = self.text(["ls-remote", "--", from, &name]) else {
            return Err(error);
        };
        let has_name = |line: &str| {
            line.split_once('\t')
                .is_some_and(|(_, found)| found == name)
        };
        if found.lines().any(has_name) {
            // Another host may have created it just now.
            self.run(&args)?;
        } else {
            self.run(["update-ref", "-d", to])?;
        }
        Ok(())
    }

    /// Fails if another host has pushed since the last fetch.
    pub fn push(&self, commit: &str) -> Result<(), GitError> {
        let branch = format!("{commit}:refs/heads/{}", self.branch()?);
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
        let new = self.replay(Some(upstream), &head, own)?;
        let new = new.unwrap_or_else(|| upstream.to_owned());
        self.check_out_only(own)?;
        // First the files and then the branch. If this is stopped in between,
        // the next commit has files of other hosts too. That does no harm,
        // because only the own folders of a commit are used above.
        self.run(["read-tree", "--reset", "-u", &new])?;
        self.run(["update-ref", "refs/heads/main", &new, &head])?;
        Ok(new)
    }

    /// The roots in this commit of a shared branch that were not written from
    /// here, although they have the same name. Another machine uses them.
    ///
    /// All that this host has sent is part of its own history too, or of the
    /// one that it had before it changed to another branch. So anything else in
    /// such a folder came from somewhere else.
    pub fn taken<'a>(
        &self,
        upstream: Option<&str>,
        own: &'a [Root],
    ) -> Result<Vec<&'a Root>, GitError> {
        let Some(upstream) = upstream else {
            return Ok(Vec::new());
        };
        let folders = || own.iter().map(Root::folder);
        let theirs = self.find(upstream, folders())?;
        let base = match self.id_of("refs/heads/main")? {
            Some(head) => self.base(&head, upstream)?,
            None => None,
        };
        let sent = match base {
            Some(base) => self.find(&base, folders())?,
            None => vec![None; own.len()],
        };
        let mut taken = Vec::new();
        for (root, (theirs, sent)) in own.iter().zip(theirs.into_iter().zip(sent)) {
            if theirs.is_some() && theirs != sent && !self.was_sent(root, &theirs, upstream)? {
                taken.push(root);
            }
        }
        Ok(taken)
    }

    /// Whether the folder in the shared branch is as this host left it, when it
    /// changed to another branch.
    fn was_sent(
        &self,
        root: &Root,
        theirs: &Option<String>,
        upstream: &str,
    ) -> Result<bool, GitError> {
        let heads = self.text(["for-each-ref", "--format=%(objectname)", &left(root)])?;
        for head in heads.lines() {
            if let Some(base) = self.base(head, upstream)?
                && self.find(&base, [root.folder()].into_iter())?.first() == Some(theirs)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The newest commit that both have in their history.
    fn base(&self, one: &str, other: &str) -> Result<Option<String>, GitError> {
        match self.text(["merge-base", one, other]) {
            Ok(base) => Ok(Some(base.trim().to_owned())),
            // Git says nothing if there is none.
            Err(GitError::Failed { message, .. }) if message.is_empty() => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Keeps the commits up to now, also when they leave the branch.
    pub fn keep(&self, root: &Root) -> Result<(), GitError> {
        let head = self.head()?;
        let name = format!("refs/trops/kept/{}/{head}", root.folder());
        self.run(["update-ref", &name, &head])?;
        Ok(())
    }

    /// Copies every commit that is not in `upstream` yet, with its time and
    /// message. None are joined, so each version of a file stays. Returns the
    /// newest commit, or nothing if there is nothing to copy.
    ///
    /// Without `upstream`, it starts a new history with all commits of `own`.
    fn replay(
        &self,
        upstream: Option<&str>,
        head: &str,
        own: &[Root],
    ) -> Result<Option<String>, GitError> {
        let folders: Vec<String> = own.iter().map(Root::folder).collect();
        let range = match upstream {
            Some(upstream) => vec![format!("{upstream}..{head}")],
            None => {
                let start = [head.to_owned(), "--".to_owned()];
                start.into_iter().chain(folders.clone()).collect()
            }
        };
        let options = [
            "log",
            "-z",
            "--reverse",
            "--topo-order",
            "--no-color",
            "--no-show-signature",
            "--date=raw",
            "--format=tformat:%H%x00%an <%ae> %ad%x00%cn <%ce> %cd%x00%B",
        ];
        let list = self.run(options.map(str::to_owned).into_iter().chain(range))?;
        let fields: Vec<&[u8]> = list.split(|byte| *byte == 0).collect();
        let commits: Vec<&[&[u8]]> = fields.chunks_exact(4).collect();
        if commits.is_empty() {
            return Ok(None);
        }
        let places = commits.iter().flat_map(|commit| {
            let id = String::from_utf8_lossy(commit[0]);
            folders.iter().map(move |folder| format!("{id}:{folder}"))
        });
        let trees = self.ids(places)?;
        let known = match upstream {
            Some(upstream) => self.known(upstream, head, &folders, &trees)?,
            None => 0,
        };
        let (commits, trees) = (&commits[known..], &trees[known * folders.len()..]);
        if commits.is_empty() {
            return Ok(None);
        }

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
            if index == 0
                && let Some(upstream) = upstream
            {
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
        Ok(Some(self.text(["rev-parse", NEW])?.trim().to_owned()))
    }

    /// How many of the first commits the shared branch has already, with other
    /// IDs. This happens if this host used it before, and then another branch.
    /// `trees` has the `folders` of each commit.
    fn known(
        &self,
        upstream: &str,
        head: &str,
        folders: &[String],
        trees: &[Option<String>],
    ) -> Result<usize, GitError> {
        let there = self.find(upstream, folders.iter().cloned())?;
        if there.iter().all(Option::is_none) {
            return Ok(0);
        }
        // Usually, all that is there from this host is in both histories.
        if let Some(base) = self.base(upstream, head)?
            && self.find(&base, folders.iter().cloned())? == there
        {
            return Ok(0);
        }
        // The first one like this. A later one can be the same again, and what
        // is between them may not have been sent.
        let same = trees.chunks(folders.len()).position(|own| own == there);
        Ok(same.map_or(0, |index| index + 1))
    }

    /// Leaves the folders of other hosts in Git only. Their file names may not
    /// be possible here, for example if they differ only in upper case.
    pub fn check_out_only(&self, own: &[Root]) -> Result<(), GitError> {
        let folders = own.iter().map(|root| format!("/{}/\n", root.folder()));
        self.write_folders(&folders.collect::<String>())
            .map_err(GitError::Folders)?;
        self.run(["config", "--local", "core.sparseCheckoutCone", "false"])?;
        self.run(["config", "--local", "core.sparseCheckout", "true"])?;
        Ok(())
    }

    /// In one step, because Git adds nothing from a folder that is not listed.
    fn write_folders(&self, list: &str) -> io::Result<()> {
        let info = self.path.join(".git/info");
        let new = info.join("sparse-checkout.new");
        fs::create_dir_all(&info)?;
        fs::write(&new, list)?;
        fs::rename(&new, info.join("sparse-checkout"))
    }

    /// Checks out the folders of these files too, if only some are checked out.
    /// Usually they are on the list. A new root is not, and older versions could
    /// leave the list empty when they were stopped.
    fn include<P: AsRef<Path>>(&self, files: &[P]) -> Result<(), GitError> {
        let mut list = match fs::read_to_string(self.path.join(".git/info/sparse-checkout")) {
            Ok(list) => list,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(GitError::Folders(error)),
        };
        let mut is_complete = true;
        for file in files {
            let Some(folder) = file.as_ref().iter().next() else {
                continue;
            };
            let line = format!("/{}/", folder.to_string_lossy());
            if list.lines().any(|listed| listed == line) {
                continue;
            }
            if !list.is_empty() && !list.ends_with('\n') {
                list.push('\n');
            }
            list += &(line + "\n");
            is_complete = false;
        }
        if is_complete {
            return Ok(());
        }
        self.write_folders(&list).map_err(GitError::Folders)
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

    /// The place of every file whose content was added between two commits, also
    /// if a later one deletes it. Only the commits in between count.
    pub fn added_files(
        &self,
        before: Option<&str>,
        after: &str,
    ) -> Result<BTreeSet<String>, GitError> {
        let range = match before {
            Some(before) => format!("{before}..{after}"),
            None => after.to_owned(),
        };
        let list = self.text([
            "log",
            "-z",
            "--format=",
            "--name-only",
            "--diff-filter=d",
            "--root",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--no-show-signature",
            "--no-color",
            &range,
            "--",
        ])?;
        let names = list.split('\0').filter(|name| !name.is_empty());
        Ok(names.map(str::to_owned).collect())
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
