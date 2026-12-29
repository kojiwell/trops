//! Which sessions belong together, because a login with SSH turned trops on.
//!
//! The first record of such a session names the one that the login came from.

use std::collections::{HashMap, HashSet};

use crate::history::Log;
use crate::record::SessionId;

/// The session itself, the ones that it came from, and all that came from any
/// of these.
pub fn connected(logs: &[Log], session: &SessionId) -> HashSet<SessionId> {
    let mut from: HashMap<&SessionId, &SessionId> = HashMap::new();
    let mut to: HashMap<&SessionId, Vec<&SessionId>> = HashMap::new();
    for log in logs {
        if let Some(before) = &log.session.ssh_from {
            from.insert(log.id(), before);
            to.entry(before).or_default().push(log.id());
        }
    }
    // The records come from anywhere, so they could also go round in a circle.
    let mut found = HashSet::new();
    let mut open = vec![session];
    while let Some(session) = open.pop() {
        if found.insert(session.clone()) {
            open.extend(from.get(session));
            open.extend(to.get(session).into_iter().flatten());
        }
    }
    found
}

/// Such as `k7m2q9x4 on host1`.
pub fn origin(logs: &[Log], from: &SessionId) -> String {
    match logs.iter().find(|log| log.id() == from) {
        Some(log) => format!("{from} on {}", log.session.host),
        None => format!("{from} on another host. Its records are not here"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log(id: &str, from: Option<&str>) -> Log {
        let from = from.map(|from| format!(r#","ssh_from":"{from}""#));
        let line = format!(
            r#"{{"v":1,"id":"{id}-1","time":"2026-12-24T10:00:00Z","kind":"session","actor":{{"type":"human"}},"tags":[],"host":"host1","workspace":null,"user":"user1","parent":null{}}}"#,
            from.unwrap_or_default()
        );
        Log::new(vec![serde_json::from_str(&line).unwrap()], Vec::new()).unwrap()
    }

    #[test]
    fn all_logins_belong_together() {
        let logs = [
            log("first", None),
            log("second", Some("first")),
            log("other", Some("first")),
            log("third", Some("second")),
            log("alone", None),
            // The one before is not here.
            log("left", Some("gone")),
            log("right", Some("gone")),
            log("round", Some("circle")),
            log("circle", Some("round")),
        ];
        for group in [
            &["first", "second", "other", "third"] as &[&str],
            &["alone"],
            &["left", "right", "gone"],
            &["round", "circle"],
        ] {
            let expected: HashSet<SessionId> = group.iter().map(|id| id.parse().unwrap()).collect();
            for id in group {
                assert_eq!(connected(&logs, &id.parse().unwrap()), expected, "{id}");
            }
        }
    }
}
