//! Whether this host may send its records to a shared repository.
//!
//! What was sent is hard to take back. So a person first sees what it is, and
//! allows it once for each shared repository and branch.

use std::collections::BTreeSet;
use std::fs;
use std::io;

use crate::config::TropsDir;
use crate::files;
use crate::git::{self, GitError, Repo};
use crate::root::Root;
use crate::session_log::lines_with_records;

/// A shared repository and its branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub url: String,
    pub branch: String,
}

impl Target {
    /// The one in use. Nothing if the records are only kept here.
    pub fn of(repo: &Repo) -> Result<Option<Self>, GitError> {
        let Some(url) = repo.remote()? else {
            return Ok(None);
        };
        let branch = repo.branch()?;
        Ok(Some(Self { url, branch }))
    }

    /// Not the address itself, because it can contain a password, which would
    /// stay in the list after a change.
    fn key(&self) -> String {
        git::blob_id(format!("{}\n{}", self.url, self.branch).as_bytes())
    }
}

/// What the other hosts would get now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsent {
    pub target: Target,
    /// Whether it still has to be allowed.
    pub is_first: bool,
    pub records: usize,
    /// Those with content, also if they were deleted later.
    pub files: BTreeSet<SentFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SentFile {
    pub path: String,
    /// The root of another host, whose records are here and are sent too. This
    /// happens after a change to another repository.
    pub from: Option<String>,
}

impl Unsent {
    /// Between two commits. `before` is what the shared branch has already.
    pub(crate) fn between(
        repo: &Repo,
        target: &Target,
        is_first: bool,
        before: Option<&str>,
        after: &str,
        own: &[Root],
    ) -> Result<Self, GitError> {
        let logs = repo.added_to_logs(before, after)?;
        let records = logs
            .iter()
            .map(|(_, text)| lines_with_records(text).count());
        let own: Vec<String> = own.iter().map(Root::folder).collect();
        let files = repo.added_files(before, after)?;
        let files = files.iter().filter_map(|place| {
            let (root, path) = place.split_once("/files/")?;
            // As the records call it.
            let parts = path
                .split('/')
                .map(|part| if part == "_git" { ".git" } else { part });
            Some(SentFile {
                path: format!("/{}", parts.collect::<Vec<_>>().join("/")),
                from: (!own.iter().any(|own| own == root)).then(|| root.to_owned()),
            })
        });
        Ok(Self {
            target: target.clone(),
            is_first,
            records: records.sum(),
            files: files.collect(),
        })
    }

    /// Whether a person who has seen this has also seen the other one. New
    /// records may have been added, but not the content of more files.
    pub(crate) fn covers(&self, other: &Self) -> bool {
        self.target == other.target && other.files.is_subset(&self.files)
    }
}

/// Whether records may be sent there without a question.
pub(crate) fn is_allowed(
    dir: &TropsDir,
    repo: &Repo,
    target: &Target,
    own: &[Root],
) -> Result<bool, PermissionError> {
    match load(dir)? {
        Some(list) => Ok(list.contains(&target.key())),
        None => Ok(has_sent(repo, own)?),
    }
}

/// Writes down what an earlier version has done. The caller holds the lock of
/// the sync. This comes before anything that changes what is known about the
/// shared branch.
pub(crate) fn take_over(dir: &TropsDir, repo: &Repo, own: &[Root]) -> Result<(), PermissionError> {
    if load(dir)?.is_some() {
        return Ok(());
    }
    let mut list = BTreeSet::new();
    if let Some(target) = Target::of(repo)?
        && has_sent(repo, own)?
    {
        list.insert(target.key());
    }
    Ok(save(dir, &list)?)
}

/// The caller holds the lock of the sync.
pub(crate) fn allow(dir: &TropsDir, target: &Target) -> Result<(), PermissionError> {
    let mut list = load(dir)?.unwrap_or_default();
    if list.insert(target.key()) {
        save(dir, &list)?;
    }
    Ok(())
}

/// Versions up to 1.0.0-alpha.7 did not ask, and kept no list. If they have
/// sent something, a folder of this host is in the shared branch, as far as
/// it is known here. One with the same name can also be from another machine.
fn has_sent(repo: &Repo, own: &[Root]) -> Result<bool, GitError> {
    let Some(upstream) = repo.upstream()? else {
        return Ok(false);
    };
    let there = repo.find(&upstream, own.iter().map(Root::folder))?;
    let taken = repo.taken(Some(&upstream), own)?;
    let mut roots = own.iter().zip(there);
    Ok(roots.any(|(root, there)| there.is_some() && !taken.contains(&root)))
}

#[derive(Debug, thiserror::Error)]
pub enum PermissionError {
    #[error("cannot use the list of allowed repositories: {0}")]
    Io(#[from] io::Error),
    #[error(transparent)]
    Git(#[from] GitError),
}

/// Nothing if there is no list yet.
fn load(dir: &TropsDir) -> io::Result<Option<BTreeSet<String>>> {
    match fs::read(dir.allowed()) {
        // If it is broken, trops asks again.
        Ok(json) => Ok(Some(serde_json::from_slice(&json).unwrap_or_default())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn save(dir: &TropsDir, list: &BTreeSet<String>) -> io::Result<()> {
    let path = dir.allowed();
    let json = serde_json::to_vec(list).expect("it is a list of texts");
    // In one step, because it is also read without the lock.
    let new = path.with_extension("new");
    files::write_private(&new, &json)?;
    fs::rename(&new, &path)
}
