//! Runs Git in the repository of trops.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use nix::fcntl::{FcntlArg, FdFlag, fcntl};
use sha1::{Digest, Sha1};

use crate::commit_message;
use crate::config::TropsDir;
use crate::files::place_below_files;
use crate::mask::mask;
use crate::record::RecordId;
use crate::root::Root;
use crate::session_log::{self, Lines};

/// The shared branch, as this host saw it last. It has this name whatever the
/// branch is called in the shared repository.
const UPSTREAM: &str = "refs/remotes/origin/main";
/// A commit that was being sent when the last sync was stopped or failed. It is
/// not known whether the shared repository has it.
const PUSHING: &str = "refs/trops/pushing";
/// What was sent to a repository that was used before this one.
const SENT: &str = "refs/trops/sent";
/// Commits that were copied, before the branch moves to them.
const REBASED: &str = "refs/trops/rebased";
/// Content that no commit has, while the rest is tidied up.
const USED: &str = "refs/trops/used";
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
    #[error("cannot tidy up the repository: {0}")]
    Tidy(io::Error),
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

/// What does not belong into the history any more.
#[derive(Debug, Default)]
pub struct Filter {
    /// The folders of the roots whose records were deleted.
    pub folders: Vec<String>,
    /// Below the folder with the files, such as `etc/hosts`.
    pub files: HashSet<String>,
    /// Everything below these. An empty one is for all files.
    pub directories: Vec<String>,
    /// Versions that a remaining record needs: the place and the ID.
    pub used: HashSet<(String, String)>,
    /// The deleted records of each session. If one of them was an output, its
    /// file is deleted too.
    pub lines: BTreeMap<String, Lines>,
}

impl Filter {
    fn is_deleted(&self, place: &str, blob: &str) -> bool {
        self.has(place.as_bytes()) && !self.used.contains(&(place.to_owned(), blob.to_owned()))
    }

    /// Whether this is the place of a deleted file or output.
    fn has(&self, place: &[u8]) -> bool {
        let place = String::from_utf8_lossy(place);
        self.folders.iter().any(|folder| {
            let Some(rest) = place.strip_prefix(folder.as_str()) else {
                return false;
            };
            if let Some(file) = rest.strip_prefix("/files/") {
                self.has_file(file)
            } else if let Some(output) = rest.strip_prefix("/output/") {
                self.has_output(output)
            } else {
                false
            }
        })
    }

    /// The name of such a file is the ID of its record, as in
    /// `2026-12/k7m2q9x4-5.txt`.
    fn has_output(&self, file: &str) -> bool {
        let name = file.rsplit('/').next().unwrap_or(file);
        let id = name.strip_suffix(".txt").map(str::parse::<RecordId>);
        let Some(Ok(id)) = id else {
            return false;
        };
        let lines = self.lines.get(&id.session.to_string());
        lines.is_some_and(|lines| lines.contains_key(&id.number))
    }

    fn lines_of(&self, place: &str) -> Option<&Lines> {
        let folder = |folder: &String| {
            let rest = place.strip_prefix(folder.as_str());
            rest.is_some_and(|rest| rest.starts_with("/logs/"))
        };
        let name = place.rsplit('/').next()?.strip_suffix(".jsonl")?;
        let is_own = self.folders.iter().any(folder);
        is_own.then(|| self.lines.get(name)).flatten()
    }

    /// Whether the message of a commit has the name of a deleted file.
    fn hides(&self, commit: &Commit) -> bool {
        let message = String::from_utf8_lossy(&commit.message);
        let Some(paths) = commit_message::paths(&message) else {
            return false;
        };
        let files = paths.map(|path| {
            let file = place_below_files(Path::new(path));
            file.to_string_lossy().into_owned()
        });
        // The end of a path can look like tags. The commit has the file.
        let is_in_commit = |file: &&String| {
            commit.changes.iter().any(|change| {
                let place = String::from_utf8_lossy(&change.place);
                place.split_once("/files/").map(|(_, file)| file) == Some(file)
            })
        };
        match files.iter().find(is_in_commit) {
            Some(file) => self.has_file(file),
            // Git may have changed the spaces in it.
            None => {
                files.iter().any(|file| self.has_file(file))
                    || commit.changes.iter().any(|change| self.has(&change.place))
            }
        }
    }

    fn has_file(&self, file: &str) -> bool {
        self.files.contains(file) || self.directories.iter().any(|name| is_below(file, name))
    }
}

/// Also if it is the same.
fn is_below(place: &str, directory: &str) -> bool {
    let rest = place.strip_prefix(directory);
    directory.is_empty() || rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

struct Commit {
    parent: Option<String>,
    author: Vec<u8>,
    committer: Vec<u8>,
    message: Vec<u8>,
    changes: Vec<FileOfCommit>,
}

struct FileOfCommit {
    mode: String,
    /// Nothing if it was deleted.
    blob: Option<String>,
    place: Vec<u8>,
}

/// As `git fast-import` reads it, whatever the name is.
fn quoted(place: &[u8]) -> Vec<u8> {
    let mut text = vec![b'"'];
    for byte in place {
        match byte {
            b'"' | b'\\' => text.extend([b'\\', *byte]),
            b' '..=b'~' => text.push(*byte),
            _ => text.extend(format!("\\{byte:03o}").into_bytes()),
        }
    }
    text.push(b'"');
    text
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
            // Tells later, in the other repository, what is from this host.
            for commit in self.sent()? {
                self.run(["update-ref", &format!("{SENT}/{commit}"), &commit])?;
            }
            // What the other repository had says nothing about this one.
            self.run(["update-ref", "-d", UPSTREAM])?;
            self.run(["update-ref", "-d", PUSHING])?;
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
        filter: Option<&Filter>,
    ) -> Result<(), GitError> {
        if self.remote()?.is_some() {
            self.leave_others(own, filter)?;
        }
        self.run(["update-ref", "-d", UPSTREAM])?;
        self.run(["update-ref", "-d", PUSHING])?;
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
    /// commits. What other hosts sent to one branch must not get into another,
    /// and neither must what was deleted here after it was sent.
    fn leave_others(&self, own: &[Root], filter: Option<&Filter>) -> Result<(), GitError> {
        let Some(head) = self.id_of("refs/heads/main")? else {
            return Ok(());
        };
        // Tells later that the folders in the old branch are from this host.
        if let Some(sent) = self.newest_sent(&head)? {
            for root in own {
                let name = format!("{}/{sent}", left(root));
                self.run(["update-ref", &name, &sent])?;
            }
        }
        let clean = match filter {
            Some(filter) => self.rewrite(&head, &[], filter, &[])?,
            None => Some(head.clone()),
        };
        let new = match clean {
            Some(clean) if !own.is_empty() => self.replay(None, &clean, own)?,
            _ => None,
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
        self.fetch_branch("origin", &self.branch()?, UPSTREAM)?;
        // Now it is known what the shared repository has.
        self.run(["update-ref", "-d", PUSHING])?;
        Ok(())
    }

    /// The commits that the shared repository has, or may have.
    pub fn sent(&self) -> Result<Vec<String>, GitError> {
        let commits = [self.id_of(UPSTREAM)?, self.id_of(PUSHING)?];
        Ok(commits.into_iter().flatten().collect())
    }

    /// The same, and those that other repositories and branches have.
    pub fn sent_anywhere(&self) -> Result<Vec<String>, GitError> {
        let mut commits = self.sent()?;
        let format = "--format=%(objectname)";
        let list = self.text(["for-each-ref", format, SENT, "refs/trops/left"])?;
        commits.extend(list.lines().map(str::to_owned));
        commits.sort();
        commits.dedup();
        Ok(commits)
    }

    /// The newest commit in this history that was sent.
    fn newest_sent(&self, head: &str) -> Result<Option<String>, GitError> {
        let mut commits = self.sent()?;
        let list = self.text(["for-each-ref", "--format=%(objectname)", SENT])?;
        commits.extend(list.lines().map(str::to_owned));
        if commits.is_empty() {
            return Ok(None);
        }
        let start = ["rev-list", "--first-parent", "--parents", head, "--not"];
        let args = start.into_iter().chain(commits.iter().map(String::as_str));
        let unsent = self.text(args)?;
        Ok(match unsent.lines().last() {
            None => Some(head.to_owned()),
            Some(oldest) => oldest.split(' ').nth(1).map(str::to_owned),
        })
    }

    /// Whether this host has commits that the shared repository does not have.
    pub fn has_unsent_commits(&self) -> Result<bool, GitError> {
        let head = self.head()?;
        let mut args = vec!["rev-list", "--max-count=1", &head];
        let upstream = self.upstream()?;
        args.extend(upstream.iter().flat_map(|upstream| ["--not", upstream]));
        Ok(!self.text(args)?.is_empty())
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
        let mut result = self.run(&args);
        // Seen on a busy computer, while another host was sending: the shared
        // repository did not find the commit that it had just named. Why is not
        // known. Git does not translate this.
        for wait in [200, 500, 1500] {
            if !matches!(&result, Err(GitError::Failed { message, .. })
                if message.contains("upload-pack: not our ref"))
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(wait));
            result = self.run(&args);
        }
        let Err(error) = result else {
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
        // If this is stopped, nobody knows whether the commit has arrived.
        self.run(["update-ref", PUSHING, commit])?;
        let branch = format!("{commit}:refs/heads/{}", self.branch()?);
        let options = ["--quiet", "--no-recurse-submodules"];
        self.run(
            ["push"]
                .into_iter()
                .chain(options)
                .chain(["origin", &branch]),
        )?;
        self.run(["update-ref", "-d", PUSHING])?;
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
    /// changed to another branch or repository.
    fn was_sent(
        &self,
        root: &Root,
        theirs: &Option<String>,
        upstream: &str,
    ) -> Result<bool, GitError> {
        let format = "--format=%(objectname)";
        let heads = self.text(["for-each-ref", format, &left(root), SENT])?;
        for head in heads.lines() {
            if let Some(base) = self.base(head, upstream)?
                && self.find(&base, [root.folder()].into_iter())?.first() == Some(theirs)
            {
                return Ok(true);
            }
        }
        // Another host may have copied the commits, if something was deleted
        // before it sent them to another repository. A log of this host cannot
        // come from another machine, so the whole folder is from here.
        let Some(head) = self.id_of("refs/heads/main")? else {
            return Ok(false);
        };
        let folder = root.folder();
        let commits = self.text([
            "log",
            "--format=%H",
            "--no-show-signature",
            &head,
            "--",
            &folder,
        ])?;
        let trees = commits.lines().map(|commit| format!("{commit}:{folder}"));
        Ok(self.ids(trees)?.contains(theirs))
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

        let mut script = Vec::new();
        for (index, commit) in commits.iter().enumerate() {
            let [_, author, committer, message] = commit else {
                unreachable!("each has four fields")
            };
            let mut add = |parts: &[&[u8]]| parts.iter().for_each(|part| script.extend(*part));
            add(&[b"commit ", REBASED.as_bytes(), b"\nauthor ", author]);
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
        Ok(Some(self.text(["rev-parse", REBASED])?.trim().to_owned()))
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
        let logs = self.log_files(commit)?.into_iter();
        Ok(logs.map(|(path, _, size)| (path, size)).collect())
    }

    /// The path, the ID and the size of every log in this commit.
    fn log_files(&self, commit: &str) -> Result<Vec<(PathBuf, String, u64)>, GitError> {
        let logs = self.folders(commit)?;
        let logs = logs.iter().map(|folder| format!("{folder}/logs"));
        let options = ["ls-tree", "-r", "-l", "-z", commit, "--"];
        let list = self.text(options.map(str::to_owned).into_iter().chain(logs))?;
        let files = list.split('\0').filter_map(|line| {
            let (about, path) = line.split_once('\t')?;
            let mut about = about.split_whitespace().skip(2);
            let (id, size) = (about.next()?.to_owned(), about.next()?.parse().ok()?);
            Some((PathBuf::from(path), id, size))
        });
        Ok(files.collect())
    }

    /// What the logs in `after` have more than those in `before`. Lines are only
    /// added to a log, so this is its end.
    pub fn added_to_logs(
        &self,
        before: Option<&str>,
        after: &str,
    ) -> Result<Vec<(PathBuf, Vec<u8>)>, GitError> {
        let known = match before {
            Some(before) => self.sizes(before)?,
            None => HashMap::new(),
        };
        let from = |path: &PathBuf| known.get(path).copied().unwrap_or(0);
        let (mut paths, mut ids) = (Vec::new(), String::new());
        for (path, id, size) in self.log_files(after)? {
            if size > from(&path) {
                ids += &format!("{id}\n");
                paths.push(path);
            }
        }
        let logs = self.contents(paths, &ids)?.into_iter();
        let logs = logs.map(|(path, mut text)| {
            let from = usize::try_from(from(&path)).unwrap_or(usize::MAX);
            text.drain(..from.min(text.len()));
            (path, text)
        });
        Ok(logs.collect())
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
        self.contents(paths, &ids)
    }

    /// The content of these files. Each line of `ids` is for one of them.
    fn contents(
        &self,
        paths: Vec<PathBuf>,
        ids: &str,
    ) -> Result<Vec<(PathBuf, Vec<u8>)>, GitError> {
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
                let added: usize = fields.next()?.parse().ok()?;
                let removed: usize = fields.next()?.parse().ok()?;
                // The line of a deleted record is empty, but still there.
                let count = added.saturating_sub(removed);
                fields.next()?.starts_with(&start).then_some(count)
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

    /// Whether a commit has a file that the filter deletes.
    pub fn has_files_of(&self, commit: &str, filter: &Filter) -> Result<bool, GitError> {
        let places = self.places(commit, &filter.folders)?;
        Ok(places.iter().any(|(place, _)| filter.has(place)))
    }

    /// The heads that were kept because another machine uses the name of a root.
    /// They were never sent.
    pub fn kept(&self) -> Result<Vec<(String, String)>, GitError> {
        let format = "--format=%(refname) %(objectname)";
        let list = self.text(["for-each-ref", format, "refs/trops/kept"])?;
        let kept = list.lines().filter_map(|line| line.split_once(' '));
        Ok(kept
            .map(|(name, id)| (name.to_owned(), id.to_owned()))
            .collect())
    }

    /// Lets the branch and the files here be as in this commit, which has the
    /// same history without what was deleted. The caller holds the lock.
    pub fn move_to(&self, new: &str, filter: &Filter) -> Result<(), GitError> {
        let head = self.head()?;
        // In this order as in `rebase`. If this is stopped in between, the same
        // is done again.
        self.run(["read-tree", "--reset", "-u", new])?;
        self.run(["update-ref", "refs/heads/main", new, &head])?;
        // Written, but not committed when trops was stopped.
        let others = self.text(["ls-files", "--others", "-z"])?;
        for place in others.split('\0').filter(|place| !place.is_empty()) {
            if filter.is_deleted(place, "") {
                let path = self.path.join(place);
                fs::remove_file(path).map_err(GitError::Tidy)?;
            }
        }
        Ok(())
    }

    /// Moves a kept head.
    pub fn move_kept(&self, name: &str, new: Option<&str>) -> Result<(), GitError> {
        match new {
            Some(new) => self.run(["update-ref", name, new])?,
            None => self.run(["update-ref", "-d", name])?,
        };
        Ok(())
    }

    /// Copies the commits after those in `sent`, without what the filter
    /// deletes, and returns the newest commit. The others stay as they are, and
    /// so does everything if nothing is to be deleted. If the newest commit of
    /// `sent` has files of the `newest` folders that are deleted, one more commit
    /// takes them away. No branch is changed.
    pub fn rewrite(
        &self,
        head: &str,
        sent: &[String],
        filter: &Filter,
        newest: &[String],
    ) -> Result<Option<String>, GitError> {
        let mut logs = HashMap::new();
        let commits = self.commits(head, sent)?;
        let is_changed = |commit: &Commit, logs: &mut _| -> Result<bool, GitError> {
            for change in &commit.changes {
                if change.blob.is_some() && self.filtered(change, filter, logs)? != Some(None) {
                    return Ok(true);
                }
            }
            Ok(filter.hides(commit))
        };
        let mut first = commits.len();
        for (index, commit) in commits.iter().enumerate() {
            if is_changed(commit, &mut logs)? {
                first = index;
                break;
            }
        }
        let base = match commits.get(first) {
            Some(commit) => commit.parent.clone(),
            None => Some(head.to_owned()),
        };

        // Which of the deleted files are there, and which version of each log.
        let mut present: HashMap<Vec<u8>, String> = HashMap::new();
        let folders: Vec<String> = filter.folders.iter().chain(newest).cloned().collect();
        if let Some(base) = &base {
            for (place, blob) in self.places(base, &folders)? {
                present.insert(place, blob);
            }
        }
        let mut script = Vec::new();
        let mut is_empty = true;
        let mut add_commit = |about: [&[u8]; 3], changes: &[u8]| {
            let [author, committer, message] = about;
            let mut add = |parts: &[&[u8]]| parts.iter().for_each(|part| script.extend(*part));
            add(&[b"commit ", REBASED.as_bytes(), b"\nauthor ", author]);
            add(&[b"\ncommitter ", committer]);
            add(&[
                format!("\ndata {}\n", message.len()).as_bytes(),
                message,
                b"\n",
            ]);
            if is_empty && let Some(base) = &base {
                add(&[b"from ", base.as_bytes(), b"\n"]);
            }
            add(&[changes, b"\n"]);
            is_empty = false;
        };
        for commit in &commits[first..] {
            let (mut deleted, mut written) = (Vec::new(), Vec::new());
            for change in &commit.changes {
                let place = quoted(&change.place);
                let Some(blob) = &change.blob else {
                    // It may not have got there in the first place.
                    if present.remove(&change.place).is_some() || !filter.has(&change.place) {
                        deleted.extend([b"D ".as_slice(), &place, b"\n"].concat());
                    }
                    continue;
                };
                let Some(text) = self.filtered(change, filter, &mut logs)? else {
                    continue;
                };
                written.extend(match text {
                    None => format!("M {} {blob} ", change.mode).into_bytes(),
                    Some(_) => format!("M {} inline ", change.mode).into_bytes(),
                });
                written.extend([&place, b"\n".as_slice()].concat());
                let mut blob = blob.clone();
                if let Some(text) = text {
                    blob = blob_id(&text);
                    logs.insert(blob.clone(), None);
                    written.extend(format!("data {}\n", text.len()).into_bytes());
                    written.extend(text);
                    written.push(b'\n');
                }
                present.insert(change.place.clone(), blob);
            }
            deleted.extend(written);
            if deleted.is_empty() {
                continue;
            }
            let message: &[u8] = match filter.hides(commit) {
                true => commit_message::WITHOUT_NAME.as_bytes(),
                false => &commit.message,
            };
            add_commit([&commit.author, &commit.committer, message], &deleted);
        }

        let mut changes = Vec::new();
        let mut places: Vec<_> = present.into_iter().collect();
        places.sort();
        for (place, blob) in places {
            let name = String::from_utf8_lossy(&place);
            if !newest.iter().any(|folder| is_below(&name, folder)) {
                continue;
            }
            let change = FileOfCommit {
                mode: "100644".to_owned(),
                blob: Some(blob.clone()),
                place,
            };
            let quoted = quoted(&change.place);
            match self.filtered(&change, filter, &mut logs)? {
                None => changes.extend([b"D ".as_slice(), &quoted, b"\n"].concat()),
                Some(Some(text)) => {
                    let data = format!("\ndata {}\n", text.len()).into_bytes();
                    let parts = [b"M 100644 inline ", quoted.as_slice(), &data, &text, b"\n"];
                    changes.extend(parts.concat());
                }
                Some(None) => {}
            }
        }
        if !changes.is_empty() {
            let who = self.run(["var", "GIT_COMMITTER_IDENT"])?;
            let who = who.trim_ascii_end();
            add_commit([who, who, b"Delete records"], &changes);
        }
        if is_empty {
            return Ok(base);
        }
        self.run_with_input(["fast-import", "--quiet", "--force"], &script)?;
        Ok(Some(self.text(["rev-parse", REBASED])?.trim().to_owned()))
    }

    /// Nothing if this version is deleted. Otherwise the new content, if it is
    /// not the same as before. `logs` has what was found out earlier.
    fn filtered(
        &self,
        change: &FileOfCommit,
        filter: &Filter,
        logs: &mut HashMap<String, Option<Vec<u8>>>,
    ) -> Result<Option<Option<Vec<u8>>>, GitError> {
        let place = String::from_utf8_lossy(&change.place);
        let blob = change.blob.as_deref().unwrap_or_default();
        if filter.is_deleted(&place, blob) {
            return Ok(None);
        }
        let Some(lines) = filter.lines_of(&place) else {
            return Ok(Some(None));
        };
        if let Some(known) = logs.get(blob) {
            return Ok(Some(known.clone()));
        }
        let text = session_log::without(&self.content(blob)?, lines);
        logs.insert(blob.to_owned(), text.clone());
        Ok(Some(text))
    }

    /// Whether `rewrite` would change anything in the commits after `sent`.
    pub fn has_deleted(
        &self,
        head: &str,
        sent: &[String],
        filter: &Filter,
    ) -> Result<bool, GitError> {
        let mut logs = HashMap::new();
        for commit in self.commits(head, sent)? {
            for change in &commit.changes {
                if change.blob.is_some() && self.filtered(change, filter, &mut logs)? != Some(None)
                {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// The commits after those in `sent`, the oldest first, with the files that
    /// each one changed.
    fn commits(&self, head: &str, sent: &[String]) -> Result<Vec<Commit>, GitError> {
        let options = [
            "log",
            "-z",
            "--first-parent",
            "--reverse",
            "--topo-order",
            "--no-color",
            "--no-show-signature",
            "--no-patch",
            "--date=raw",
            "--format=tformat:%H%x00%P%x00%an <%ae> %ad%x00%cn <%ce> %cd%x00%B",
            head,
            "--not",
        ];
        let args = options.into_iter().chain(sent.iter().map(String::as_str));
        let list = self.run(args)?;
        let fields: Vec<&[u8]> = list.split(|byte| *byte == 0).collect();
        let mut commits = Vec::new();
        let mut pairs = String::new();
        let mut index = HashMap::new();
        for field in fields.chunks_exact(5) {
            let id = String::from_utf8_lossy(field[0]).into_owned();
            let parents = String::from_utf8_lossy(field[1]).into_owned();
            let parent = parents.split(' ').next().filter(|id| !id.is_empty());
            pairs += &match parent {
                Some(parent) => format!("{id} {parent}\n"),
                None => format!("{id}\n"),
            };
            index.insert(id, commits.len());
            commits.push(Commit {
                parent: parent.map(str::to_owned),
                author: field[2].to_owned(),
                committer: field[3].to_owned(),
                message: field[4].to_owned(),
                changes: Vec::new(),
            });
        }
        if commits.is_empty() {
            return Ok(commits);
        }
        let options = [
            "diff-tree",
            "--stdin",
            "-r",
            "-z",
            "--root",
            "--raw",
            "--no-abbrev",
            "--no-renames",
        ];
        let list = self.run_with_input(options, pairs.as_bytes())?;
        let mut parts = list.split(|byte| *byte == 0);
        let mut current = 0;
        while let Some(part) = parts.next() {
            let about = String::from_utf8_lossy(part);
            let Some(about) = about.strip_prefix(':') else {
                if let Some(index) = index.get(about.trim()) {
                    current = *index;
                }
                continue;
            };
            let fields: Vec<&str> = about.split(' ').collect();
            let (&[_, mode, _, blob, kind], Some(place)) = (fields.as_slice(), parts.next()) else {
                return Err(GitError::Failed {
                    command: "diff-tree".to_owned(),
                    message: format!("cannot understand {about}"),
                });
            };
            commits[current].changes.push(FileOfCommit {
                mode: mode.to_owned(),
                blob: (kind != "D").then(|| blob.to_owned()),
                place: place.to_owned(),
            });
        }
        Ok(commits)
    }

    /// All files below these folders in a commit, with their IDs. The names are
    /// bytes, because they can be anything.
    fn places(&self, commit: &str, folders: &[String]) -> Result<Vec<(Vec<u8>, String)>, GitError> {
        if folders.is_empty() {
            return Ok(Vec::new());
        }
        let args = ["ls-tree", "-r", "-z", commit, "--"].map(str::to_owned);
        let list = self.run(args.into_iter().chain(folders.iter().cloned()))?;
        let files = list.split(|byte| *byte == 0).filter_map(|line| {
            let end = line.iter().position(|byte| *byte == b'\t')?;
            let about = String::from_utf8_lossy(&line[..end]);
            Some((
                line[end + 1..].to_owned(),
                about.split(' ').next_back()?.to_owned(),
            ))
        });
        Ok(files.collect())
    }

    /// Removes everything that nothing leads to any more. `used` has IDs that
    /// may be content without a commit, which stays. The caller makes sure that
    /// nothing is recorded or fetched at the same time. `locks` are the files that
    /// keep the others out.
    pub fn tidy_up(&self, used: &BTreeSet<String>, locks: [&File; 2]) -> Result<(), GitError> {
        for name in [REBASED, NEXT] {
            self.run(["update-ref", "-d", name])?;
        }
        let ids: String = used.iter().map(|id| format!("{id}\n")).collect();
        let format = "--batch-check=%(objecttype) %(objectname)";
        let found = self.run_with_input(["cat-file", format], ids.as_bytes())?;
        let found = String::from_utf8_lossy(&found);
        let blobs = found.lines().filter_map(|line| line.strip_prefix("blob "));
        let list: String = blobs
            .map(|id| format!("100644 blob {id}\t{id}\n"))
            .collect();
        let tree = self.run_with_input(["mktree"], list.as_bytes())?;
        let tree = String::from_utf8_lossy(&tree).trim().to_owned();
        self.run(["update-ref", USED, &tree])?;

        // The names of files are in the messages of these, too.
        self.run([
            "reflog",
            "expire",
            "--expire=now",
            "--expire-unreachable=now",
            "--all",
        ])?;
        for name in ["COMMIT_EDITMSG", "ORIG_HEAD"] {
            match fs::remove_file(self.path.join(".git").join(name)) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => {
                    return Err(GitError::Tidy(error));
                }
                _ => {}
            }
        }
        // Git goes on if trops is stopped, and would then remove what others are
        // just writing. So it holds the locks, too.
        let share = |flag| {
            let mut files = locks.iter();
            files.try_for_each(|file| fcntl(file, FcntlArg::F_SETFD(flag)).map(drop))
        };
        share(FdFlag::empty()).map_err(|error| GitError::Tidy(error.into()))?;
        // Both keep what a branch, another ref or the index leads to.
        let result = self
            .run(["repack", "-a", "-d", "-q"])
            .and_then(|_| self.run(["prune", "--expire=now"]));
        share(FdFlag::FD_CLOEXEC).map_err(|error| GitError::Tidy(error.into()))?;
        result?;
        self.run(["update-ref", "-d", USED])?;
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
