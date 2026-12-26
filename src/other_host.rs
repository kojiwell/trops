//! Looks at what another host has recorded and shared.

use std::io;
use std::path::{Component, Path, PathBuf};

use crate::files;
use crate::history::Log;
use crate::root::{Name, Root};

#[derive(Debug, thiserror::Error)]
#[error("there are no records of {host}. Known here: {known}")]
pub struct UnknownHost {
    host: Name,
    known: String,
}

/// The roots of this host, by name. There are several if it uses workspaces.
pub fn roots(logs: &[Log], host: &Name) -> Result<Vec<Root>, UnknownHost> {
    let mut all: Vec<Root> = Vec::new();
    for root in logs.iter().filter_map(root_of) {
        if !all.contains(&root) {
            all.push(root);
        }
    }
    all.sort_by_key(|root| (root.folder(), root.user.clone()));
    let mut known: Vec<String> = all.iter().map(|root| root.host.to_string()).collect();
    known.dedup();
    all.retain(|root| root.host == *host);
    if all.is_empty() {
        let known = match known.as_slice() {
            [] => "none".to_owned(),
            known => known.join(", "),
        };
        return Err(UnknownHost {
            host: host.clone(),
            known,
        });
    }
    Ok(all)
}

/// Nothing if a name in the log is not valid.
fn root_of(log: &Log) -> Option<Root> {
    let workspace = log.session.workspace.as_deref().map(str::parse);
    Some(Root {
        host: log.session.host.parse().ok()?,
        user: log.session.user.clone(),
        workspace: workspace.transpose().ok()?,
    })
}

/// Whether to say whose records they are.
pub fn has_workspaces(roots: &[Root]) -> bool {
    roots.len() > 1 || roots.iter().any(|root| root.workspace.is_some())
}

/// The same path on another host. Its directory does not have to exist here.
pub fn full_path(path: &Path) -> io::Result<PathBuf> {
    match files::full_path(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let mut full = PathBuf::new();
            for part in std::path::absolute(path)?.components() {
                match part {
                    Component::ParentDir => {
                        full.pop();
                    }
                    part => full.push(part),
                }
            }
            Ok(full)
        }
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_that_is_only_there() {
        let path = |text: &str| full_path(Path::new(text)).unwrap();
        assert_eq!(path("/not/here/../f"), Path::new("/not/f"));
        assert_eq!(path("/not/../../f"), Path::new("/f"));
    }
}
