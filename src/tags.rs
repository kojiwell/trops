//! The tags of a session, and tags for earlier work.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::PathBuf;
use std::str::FromStr;

use crate::config::TropsDir;
use crate::history::{self, Log};
use crate::record::{Actor, Details, Record, RecordId, Request, SessionId, Tag, Target};
use crate::session::{self, SessionError};
use crate::session_log::{self, LogError};
use crate::several::{Part, Range};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("not a valid tag: {0:?}. A tag has no spaces and no commas")]
pub struct InvalidTag(String);

/// One tag, such as `app#12`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagName(String);

impl FromStr for TagName {
    type Err = InvalidTag;

    fn from_str(text: &str) -> Result<Self, InvalidTag> {
        let is_separator = |c: char| c.is_whitespace() || c.is_control() || c == ',';
        if text.is_empty() || text.contains(is_separator) {
            Err(InvalidTag(text.to_owned()))
        } else {
            Ok(Self(text.to_owned()))
        }
    }
}

impl From<TagName> for String {
    fn from(tag: TagName) -> Self {
        tag.0
    }
}

#[derive(Debug, thiserror::Error)]
pub enum TagError {
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("cannot understand {}: {source}", path.display())]
    Broken {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error("there is no record or session {0}")]
    NotFound(Target),
    #[error("{0} is from another host. To change its tags from here, run trops on first")]
    Elsewhere(Target),
    #[error("{0} is not set, so it cannot be removed")]
    NotSet(String),
    #[error("{0} cannot be added and removed at once")]
    Both(String),
    #[error("{0} does not have the tag {1}")]
    NotTagged(Target, String),
    #[error("{0} has no tags")]
    Untagged(Target),
    #[error("none of the records {0} has the tag {1}")]
    NoneTagged(Range, String),
    #[error("none of the records {0} has tags")]
    AllUntagged(Range),
    #[error("there is no work of its own in {0}, only what belongs to a command or to the session")]
    NoWork(Range),
    #[error(transparent)]
    Log(#[from] LogError),
    #[error(transparent)]
    Session(#[from] SessionError),
}

/// The tags for new records of this session.
pub fn current(dir: &TropsDir, session: &SessionId) -> Result<Vec<String>, TagError> {
    let path = dir.tags(session);
    match fs::read(&path) {
        Ok(json) => {
            serde_json::from_slice(&json).map_err(|source| TagError::Broken { path, source })
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(source) => Err(TagError::Io { path, source }),
    }
}

/// Replaces the tags for new records of this session.
pub fn set(dir: &TropsDir, session: &SessionId, tags: Vec<TagName>) -> Result<(), TagError> {
    write(dir, session, &names(tags))
}

pub fn write(dir: &TropsDir, session: &SessionId, tags: &[String]) -> Result<(), TagError> {
    let path = dir.tags(session);
    let json = serde_json::to_vec(tags).expect("a list of texts is always valid JSON");
    // A command that ends right now must not see half a file.
    let new = path.with_extension(format!("{}.new", std::process::id()));
    fs::create_dir_all(dir.tags_state())
        .and_then(|()| fs::write(&new, json))
        .and_then(|()| fs::rename(&new, &path))
        .map_err(|source| TagError::Io { path, source })
}

/// Adds some tags and takes others off, for new records of this session. The
/// other ones stay. After an error, nothing is changed.
pub fn adjust(
    dir: &TropsDir,
    session: &SessionId,
    add: Vec<TagName>,
    remove: Vec<TagName>,
) -> Result<(), TagError> {
    let (add, remove) = different(add, remove)?;
    let mut set = current(dir, session)?;
    for name in remove {
        let Some(position) = set.iter().position(|tag| *tag == name) else {
            return Err(TagError::NotSet(name));
        };
        set.remove(position);
    }
    add_missing(&mut set, &add);
    write(dir, session, &set)
}

fn add_missing(set: &mut Vec<String>, add: &[String]) {
    for tag in add {
        if !set.contains(tag) {
            set.push(tag.clone());
        }
    }
}

/// The names of the tags to add and to remove, if none is in both.
fn different(
    add: Vec<TagName>,
    remove: Vec<TagName>,
) -> Result<(Vec<String>, Vec<String>), TagError> {
    let (add, remove) = (names(add), names(remove));
    match add.iter().find(|tag| remove.contains(tag)) {
        Some(tag) => Err(TagError::Both(tag.clone())),
        None => Ok((add, remove)),
    }
}

/// How `tag` records change the tags of other records.
#[derive(Debug, Default)]
pub struct Changes<'a>(HashMap<&'a Target, Vec<(&'a RecordId, &'a Tag)>>);

impl<'a> FromIterator<&'a Record> for Changes<'a> {
    fn from_iter<T: IntoIterator<Item = &'a Record>>(records: T) -> Self {
        let mut changes = Self::default();
        for record in records {
            if let Details::Tag(tag) = &record.details {
                changes
                    .0
                    .entry(&tag.of)
                    .or_default()
                    .push((&record.id, tag));
            }
        }
        changes
    }
}

impl<'a> Changes<'a> {
    pub fn new(logs: &'a [Log]) -> Self {
        logs.iter().flat_map(|log| &log.records).collect()
    }

    /// The tags that a record has now.
    pub fn tags_of(&self, record: &Record) -> Vec<String> {
        self.apply(&record.id, &record.tags)
    }

    /// The tags that the next record of a session gets, if these are set there.
    pub fn tags_of_next(&self, session: &SessionId, set: &[String]) -> Vec<String> {
        let next = RecordId {
            session: session.clone(),
            number: u64::MAX,
        };
        self.apply(&next, set)
    }

    fn apply(&self, id: &RecordId, own: &[String]) -> Vec<String> {
        let targets = [
            Target::Record(id.clone()),
            Target::Session(id.session.clone()),
        ];
        let changes: Vec<_> = targets
            .iter()
            .filter_map(|target| self.0.get(target))
            .flatten()
            .collect();
        let is_removed = |tag: &String| {
            let mut removed = changes.iter().filter(|(_, change)| change.covers(id));
            removed.any(|(_, change)| change.remove.contains(tag))
        };
        // This also ends a tag that was given to all records of a session.
        let is_canceled = |tag: &String, by: &RecordId| {
            let mut removed = changes.iter().filter(|(_, c)| c.remove.contains(tag));
            removed.any(|(_, change)| change.cancels.contains(by))
        };
        let own = own.iter().filter(|tag| !is_removed(tag));
        let mut tags: Vec<String> = own.cloned().collect();
        for (by, change) in changes.iter().filter(|(_, change)| change.covers(id)) {
            for tag in &change.add {
                if !tags.contains(tag) && !is_canceled(tag, by) {
                    tags.push(tag.clone());
                }
            }
        }
        tags
    }

    /// The records that add one of these tags to this session or record. For a
    /// session, this includes the tags of single records.
    fn adding(&self, target: &Target, tags: &[String]) -> Vec<RecordId> {
        let is_about = |of: &Target| match (target, of) {
            (Target::Session(session), Target::Record(id)) => id.session == *session,
            (Target::Record(id), Target::Session(session)) => id.session == *session,
            _ => target == of,
        };
        let about = self.0.iter().filter(|(of, _)| is_about(of));
        let mut ids: Vec<RecordId> = about
            .flat_map(|(_, changes)| changes)
            .filter(|(_, change)| change.add.iter().any(|tag| tags.contains(tag)))
            .map(|(id, _)| (*id).clone())
            .collect();
        ids.sort_by_key(|id| (id.session.to_string(), id.number));
        ids
    }
}

/// Which tags a session has.
#[derive(Debug, Default)]
pub struct OfSession {
    /// New records get them.
    pub new: Vec<String>,
    /// Only some of the earlier records have them.
    pub earlier: Vec<String>,
}

pub fn of_session(
    dir: &TropsDir,
    logs: &[Log],
    session: &SessionId,
) -> Result<OfSession, TagError> {
    let changes = Changes::new(logs);
    let new = changes.tags_of_next(session, &current(dir, session)?);
    let log = logs
        .iter()
        .find(|log| log.records[0].id.session == *session);
    let mut earlier = tags_of_all(&changes, log.into_iter().flat_map(|log| &log.records));
    earlier.retain(|tag| !new.contains(tag));
    Ok(OfSession { new, earlier })
}

/// The tags of what is shown of these records, which is found by its tag.
pub fn tags_of_all<'a>(
    changes: &Changes,
    records: impl IntoIterator<Item = &'a Record>,
) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    for record in records {
        if matches!(
            record.details,
            Details::Session(_) | Details::Tag(_) | Details::Request(Request { text: None })
        ) {
            continue;
        }
        for tag in changes.tags_of(record) {
            if !all.contains(&tag) {
                all.push(tag);
            }
        }
    }
    all
}

/// How to change the tags of earlier work.
#[derive(Debug, Clone)]
pub enum Edit {
    Change {
        add: Vec<TagName>,
        remove: Vec<TagName>,
    },
    Clear,
}

/// What was changed for one record or session.
#[derive(Debug)]
pub struct Changed {
    pub target: Target,
    /// Who worked in the session that was tagged, or that the record is in.
    pub actor: Actor,
    /// How many records the session had.
    pub records: usize,
    pub added: Vec<String>,
    pub removed: Vec<String>,
}

/// What was done by `change`.
#[derive(Debug)]
pub struct Done {
    pub changed: Vec<Changed>,
    /// The tags to add.
    pub wanted: Vec<String>,
    /// How many records of a range had these tags already.
    pub unchanged: usize,
}

/// The tags to add and to remove, without repeated ones.
enum Names {
    Change {
        add: Vec<String>,
        remove: Vec<String>,
    },
    Clear,
}

/// A `tag` record that will be written.
struct Plan<'a> {
    target: Target,
    log: &'a Log,
    add: Vec<String>,
    remove: Vec<String>,
}

/// Changes the tags of earlier records and sessions. Nothing that was written is
/// changed: new records say what the tags belong to, one for each record or
/// session, which older versions can read too. If one part is wrong, nothing is
/// changed at all.
///
/// In a range, only those records change that need it. What is named alone has to
/// have the tags that are taken off.
pub fn change(
    dir: &TropsDir,
    session: Option<SessionId>,
    parts: Vec<Part>,
    edit: Edit,
) -> Result<Done, TagError> {
    let names = match edit {
        Edit::Change { add, remove } => {
            let (add, remove) = different(add, remove)?;
            Names::Change { add, remove }
        }
        Edit::Clear => Names::Clear,
    };
    let logs = history::logs(dir)?;
    let changes = Changes::new(&logs);
    let mut plans: Vec<Plan> = Vec::new();
    let mut seen: HashSet<Target> = HashSet::new();
    let mut unchanged = 0;

    // First, so that a range does not count them again.
    let (alone, ranges): (Vec<_>, Vec<_>) = parts
        .into_iter()
        .partition(|part| matches!(part, Part::One(_)));
    for part in alone.into_iter().chain(ranges) {
        match part {
            Part::One(target) => {
                if seen.insert(target.clone()) {
                    plans.push(plan_one(dir, &logs, &changes, target, &names)?);
                }
            }
            Part::Range(range) => {
                let (found, same) = plan_range(&logs, &changes, &range, &names)?;
                plans.extend(
                    found
                        .into_iter()
                        .filter(|plan| seen.insert(plan.target.clone())),
                );
                unchanged += same
                    .into_iter()
                    .filter(|id| seen.insert(Target::Record((*id).clone())))
                    .count();
            }
        }
    }
    // Without a session of its own, a new record goes to the tagged one. Only
    // the other host writes to a log from elsewhere.
    let writer = match session {
        Some(session) => {
            let actor = session::actor(dir, &session)?;
            Some((session, actor))
        }
        None => match plans.iter().find(|plan| plan.log.is_from_elsewhere) {
            Some(plan) => return Err(TagError::Elsewhere(plan.target.clone())),
            None => None,
        },
    };

    let mut changed = Vec::new();
    for plan in plans {
        let owner = plan.log.id().clone();
        let (session, actor) = writer.clone().unwrap_or((owner, Actor::Human));
        changed.push(apply(dir, &changes, session, actor, plan)?);
    }
    Ok(Done {
        changed,
        wanted: match names {
            Names::Change { add, .. } => add,
            Names::Clear => Vec::new(),
        },
        unchanged,
    })
}

fn plan_one<'a>(
    dir: &TropsDir,
    logs: &'a [Log],
    changes: &Changes,
    target: Target,
    names: &Names,
) -> Result<Plan<'a>, TagError> {
    let owner = match &target {
        Target::Session(id) => id,
        Target::Record(id) => &id.session,
    };
    let is_there = |log: &&Log| match &target {
        Target::Session(_) => true,
        Target::Record(id) => log.records.iter().any(|record| record.id == *id),
    };
    let log = logs.iter().find(|log| log.id() == owner).filter(is_there);
    let Some(log) = log else {
        return Err(TagError::NotFound(target));
    };
    let had = || -> Result<Vec<String>, TagError> {
        let mut had = match in_use(&target, log) {
            Some(id) => changes.tags_of_next(id, &current(dir, id)?),
            None => match &target {
                Target::Session(id) => changes.tags_of_next(id, &[]),
                Target::Record(_) => Vec::new(),
            },
        };
        let records = log.records.iter().filter(|record| match &target {
            Target::Session(_) => true,
            Target::Record(id) => record.id == *id,
        });
        add_missing(&mut had, &tags_of_all(changes, records));
        Ok(had)
    };
    let (add, remove) = match names {
        Names::Change { add, remove } => {
            if !remove.is_empty() {
                let had = had()?;
                if let Some(tag) = remove.iter().find(|tag| !had.contains(tag)) {
                    return Err(TagError::NotTagged(target, tag.clone()));
                }
            }
            (add.clone(), remove.clone())
        }
        Names::Clear => match had()? {
            had if had.is_empty() => return Err(TagError::Untagged(target)),
            had => (Vec::new(), had),
        },
    };
    Ok(Plan {
        target,
        log,
        add,
        remove,
    })
}

/// Also returns the records that have all of the tags to add already.
fn plan_range<'a>(
    logs: &'a [Log],
    changes: &Changes,
    range: &Range,
    names: &Names,
) -> Result<(Vec<Plan<'a>>, Vec<&'a RecordId>), TagError> {
    let log = logs.iter().find(|log| *log.id() == range.session);
    let ids: HashSet<&RecordId> = log
        .into_iter()
        .flat_map(|log| &log.records)
        .map(|record| &record.id)
        .collect();
    // A number in between can be missing, because its record was deleted. But a
    // wrong end is most likely a mistake.
    let missing = range.ends().into_iter().find(|end| !ids.contains(end));
    let (Some(log), None) = (log, &missing) else {
        let [first, _] = range.ends();
        return Err(TagError::NotFound(Target::Record(missing.unwrap_or(first))));
    };

    let (mut plans, mut same) = (Vec::new(), Vec::new());
    let mut removed: HashSet<String> = HashSet::new();
    let mut has_work = false;
    for record in &log.records {
        if !range.contains(&record.id) {
            continue;
        }
        let is_work = match &record.details {
            Details::Command(_) | Details::Note(_) | Details::Request(_) => true,
            // Files and output are found by the tags of their command.
            Details::File(file) => file.of.as_ref().is_none_or(|of| !ids.contains(of)),
            Details::Session(_) | Details::Output(_) | Details::Tag(_) => false,
        };
        if !is_work {
            continue;
        }
        has_work = true;
        let had = changes.tags_of(record);
        let (add, remove) = match names {
            Names::Change { add, remove } => (
                add.iter()
                    .filter(|tag| !had.contains(tag))
                    .cloned()
                    .collect(),
                remove
                    .iter()
                    .filter(|tag| had.contains(tag))
                    .cloned()
                    .collect(),
            ),
            Names::Clear => (Vec::new(), had),
        };
        removed.extend(remove.iter().cloned());
        if !add.is_empty() || !remove.is_empty() {
            plans.push(Plan {
                target: Target::Record(record.id.clone()),
                log,
                add,
                remove,
            });
        } else if matches!(names, Names::Change { add, .. } if !add.is_empty()) {
            same.push(&record.id);
        }
    }
    match names {
        _ if !has_work => Err(TagError::NoWork(range.clone())),
        Names::Change { remove, .. } => match remove.iter().find(|tag| !removed.contains(*tag)) {
            Some(tag) => Err(TagError::NoneTagged(range.clone(), tag.clone())),
            None => Ok((plans, same)),
        },
        Names::Clear if plans.is_empty() => Err(TagError::AllUntagged(range.clone())),
        Names::Clear => Ok((plans, same)),
    }
}

/// A session that can still be in use. What is set on another host cannot be
/// changed from here.
fn in_use<'a>(target: &'a Target, log: &Log) -> Option<&'a SessionId> {
    match target {
        Target::Session(id) if !log.is_from_elsewhere => Some(id),
        _ => None,
    }
}

/// A session can still be in use. The tags that are set there are then changed
/// too, and the new record only covers what the session has up to now. So
/// whoever works in it sees the tags, and can replace them for the next task.
fn apply(
    dir: &TropsDir,
    changes: &Changes,
    session: SessionId,
    actor: Actor,
    plan: Plan,
) -> Result<Changed, TagError> {
    let Plan {
        target,
        log,
        add,
        remove,
    } = plan;
    let cancels = changes.adding(&target, &remove);
    let through = match in_use(&target, log) {
        Some(id) => {
            let mut tags = current(dir, id)?;
            tags.retain(|tag| !remove.contains(tag));
            add_missing(&mut tags, &add);
            write(dir, id, &tags)?;
            // Read again only now: a command that ended in the meantime either
            // has the new tags already, or is covered.
            let contents = session_log::read(&dir.live_log(id))?;
            contents.records.last().map(|record| record.id.clone())
        }
        // Work that is not here yet has the tags that are set on that host.
        None if matches!(target, Target::Session(_)) && !remove.is_empty() => {
            log.records.last().map(|record| record.id.clone())
        }
        None => None,
    };
    let details = Details::Tag(Tag {
        of: target.clone(),
        add: add.clone(),
        remove: remove.clone(),
        cancels,
        through,
    });
    session::append(dir, session, actor, details)?;
    Ok(Changed {
        target,
        actor: log.records[0].actor.clone(),
        records: log.records.len(),
        added: add,
        removed: remove,
    })
}

/// Without repeated ones.
pub fn names(tags: Vec<TagName>) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for TagName(name) in tags {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}
