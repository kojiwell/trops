//! Which sessions belong together, because one was started from the other: by a
//! login with SSH that turned trops on, or as the session of an AI tool.
//!
//! The first record of such a session names the one that it was started from.

use std::collections::{HashMap, HashSet};

use crate::history::Log;
use crate::record::SessionId;

/// The session itself, the ones that it came from, and all that came from any
/// of these. It is the same set for each of them.
pub fn sessions(logs: &[Log], session: &SessionId) -> HashSet<SessionId> {
    let mut from: HashMap<&SessionId, &SessionId> = HashMap::new();
    let mut to: HashMap<&SessionId, Vec<&SessionId>> = HashMap::new();
    for log in logs {
        // A session has only one of the two.
        if let Some(before) = log
            .session
            .ssh_from
            .as_ref()
            .or(log.session.parent.as_ref())
        {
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

/// The sessions among these that a login with SSH came from, and whose records
/// are not here.
pub fn missing<'a>(logs: &'a [Log], sessions: &HashSet<SessionId>) -> Vec<&'a SessionId> {
    let here: HashSet<&SessionId> = logs.iter().map(Log::id).collect();
    let from = logs.iter().filter_map(|log| log.session.ssh_from.as_ref());
    let missing: HashSet<&SessionId> = from
        .filter(|id| sessions.contains(*id) && !here.contains(id))
        .collect();
    missing.into_iter().collect()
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
        with(
            id,
            "null",
            from.map(|from| format!(r#","ssh_from":"{from}""#)),
        )
    }

    fn ai(id: &str, parent: &str) -> Log {
        with(id, &format!("{parent:?}"), None)
    }

    fn with(id: &str, parent: &str, from: Option<String>) -> Log {
        let line = format!(
            r#"{{"v":1,"id":"{id}-1","time":"2026-12-24T10:00:00Z","kind":"session","actor":{{"type":"human"}},"tags":[],"host":"host1","workspace":null,"user":"user1","parent":{parent}{}}}"#,
            from.unwrap_or_default()
        );
        Log::new(vec![serde_json::from_str(&line).unwrap()], Vec::new()).unwrap()
    }

    #[test]
    fn all_that_was_started_from_each_other_belongs_together() {
        let logs = [
            log("first", None),
            log("second", Some("first")),
            log("other", Some("first")),
            log("third", Some("second")),
            ai("ai1", "third"),
            ai("ai2", "ai1"),
            log("alone", None),
            // Its shell is not here.
            ai("ai3", "closed"),
            // The one before is not here.
            log("left", Some("gone")),
            log("right", Some("gone")),
            log("round", Some("circle")),
            log("circle", Some("round")),
        ];
        for group in [
            &["first", "second", "other", "third", "ai1", "ai2"] as &[&str],
            &["alone"],
            &["ai3", "closed"],
            &["left", "right", "gone"],
            &["round", "circle"],
        ] {
            let expected: HashSet<SessionId> = group.iter().map(|id| id.parse().unwrap()).collect();
            for id in group {
                assert_eq!(sessions(&logs, &id.parse().unwrap()), expected, "{id}");
            }
        }
    }

    #[test]
    fn only_a_login_can_come_from_elsewhere() {
        let logs = [
            log("left", Some("gone")),
            ai("ai1", "left"),
            ai("ai2", "closed"),
        ];
        let missing = |id: &str| {
            let sessions = sessions(&logs, &id.parse().unwrap());
            let ids = super::missing(&logs, &sessions);
            ids.into_iter().map(ToString::to_string).collect::<Vec<_>>()
        };
        assert_eq!(missing("ai1"), ["gone"]);
        assert_eq!(missing("ai2"), [""; 0]);
    }
}
