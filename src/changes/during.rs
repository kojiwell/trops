//! Files that a command changes without naming them, as a script does.
//!
//! Only files that were recorded before are looked at, and only their size and
//! times, unless these are different. Nobody can tell whether the command made
//! a change, or someone else while it ran, so the record does not say so.

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::{
    BUDGET, Changed, Changes, ChangesError, compare, create_place, io_error, meanwhile::Meanwhile,
    now, read_json, rules_of, write_json,
};
use crate::config::Config;
use crate::deletion;
use crate::files::{self, Found, FoundFile, LIMIT, Rules, Stat, Store};
use crate::git::Repo;
use crate::record::{Actor, Details, FileState, HowFound, RecordId, Skipped};
use crate::recorded_files::{self, Recorded, RecordedFiles};
use crate::removed::Removed;
use crate::session;

const NAME: &str = "recorded.json";

/// What was known about the recorded files before a command.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Note {
    /// Since 1970.
    start: Duration,
    /// The path of each file that was compared, the hash of its values, and its
    /// newest record. All of them were as recorded, apart from those below.
    compared: Vec<(String, u64, RecordId)>,
    /// Files that were different from their record, or that changed just before.
    /// A copy of the content is in the directory of the list, by its hash.
    seen: HashMap<String, Found>,
}

fn hash(value: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// Many files are only read when the list was made again, usually in less than a
/// second. On a slow disk, the rest is compared before the next commands.
const TIME: Duration = Duration::from_secs(3);

/// How much is still read for this command.
struct Budget(u64);

impl Budget {
    fn allows(&mut self, stat: &Stat) -> bool {
        let size = stat.size.min(LIMIT);
        let is_enough = size <= self.0;
        if is_enough {
            self.0 -= size;
        }
        is_enough
    }
}

/// They take time to make, and usually no file has to be read.
struct LazyRules<'a> {
    changes: &'a Changes<'a>,
    rules: Option<Rules>,
}

impl LazyRules<'_> {
    fn look(&mut self, path: &Path) -> Result<Found, ChangesError> {
        if self.rules.is_none() {
            self.rules = Some(rules_of(self.changes.dir, self.changes.home.as_deref())?);
        }
        let rules = self.rules.as_ref().expect("it was just set");
        Ok(files::look(path, rules).unwrap_or(Found::Unknown))
    }
}

impl Changes<'_> {
    fn lazy_rules(&self) -> LazyRules<'_> {
        LazyRules {
            changes: self,
            rules: None,
        }
    }

    /// Notes how the recorded files are now, except those that the line names.
    pub(super) fn note_recorded(&self, named: &HashSet<PathBuf>) -> Result<(), ChangesError> {
        let settings = Config::read(&self.dir.config())?.recorded_files;
        if !settings.check {
            return Ok(());
        }
        let start = now();
        let mut list = RecordedFiles::load(self.dir, self.session)?;
        let mut note = Note {
            start,
            compared: Vec::with_capacity(list.files().len()),
            seen: HashMap::new(),
        };
        let mut unknown = Vec::new();
        for (path, file) in list.files() {
            let is_skipped = file.on_network_disk == Some(true) && !settings.on_network_disks;
            if is_skipped || file.is_busy() || named.contains(Path::new(path)) {
                continue;
            }
            let stat = Stat::of(path.as_ref());
            if stat.is_some() && stat == file.stat && file.on_network_disk.is_some() {
                note.compared
                    .push((path.clone(), hash(&stat), file.id.clone()));
            } else {
                unknown.push((file.time, path.clone(), stat));
            }
        }

        let mut budget = Budget(BUDGET as u64);
        let mut rules = self.lazy_rules();
        unknown.sort_by_key(|(time, ..)| std::cmp::Reverse(*time));
        let began = Instant::now();
        for (_, path, stat) in unknown {
            if began.elapsed() > TIME {
                break;
            }
            if let Some(stat) = &stat
                && list.is_on_network_disk(&path, stat)
                && !settings.on_network_disks
            {
                continue;
            }
            let values = hash(&stat);
            let Some(seen) = self.see(&mut list, &path, stat, &mut budget, &mut rules)? else {
                continue;
            };
            let file = &list.files()[&path];
            note.compared.push((path.clone(), values, file.id.clone()));
            if let Some(seen) = seen {
                note.seen.insert(path, seen);
            }
        }
        // Without it, the next command only has more to do.
        let _ = list.keep();
        let place = self.place();
        create_place(&place)?;
        write_json(&place.join(NAME), &note)
    }

    /// Looks at one file. Nothing if it cannot be compared now, and nothing
    /// inside if it is as it was recorded.
    fn see(
        &self,
        list: &mut RecordedFiles,
        path: &str,
        stat: Option<Stat>,
        budget: &mut Budget,
        rules: &mut LazyRules,
    ) -> Result<Option<Option<Found>>, ChangesError> {
        let file = &list.files()[path];
        let Some(stat) = stat else {
            // It is gone, or in a directory that is closed now.
            let found = rules.look(path.as_ref())?;
            return Ok((found == Found::Missing).then_some(Some(Found::Missing)));
        };
        if Some(&stat) == file.stat.as_ref() {
            return Ok(Some(None));
        }
        if let Some(differs) = &file.differs
            && differs.stat == stat
            && (differs.skipped.is_some() || has_copy(self, differs))
        {
            return Ok(Some(Some(Found::File(differs.clone()))));
        }
        if !budget.allows(&stat) {
            return Ok(None);
        }
        let unchanged = match file.is_new && file.state.blob.is_some() {
            true => files::look_if_same(path.as_ref(), &file.state),
            false => None,
        };
        let found = match unchanged {
            Some(found) => Found::File(Box::new(found)),
            None => rules.look(path.as_ref())?,
        };
        let Found::File(mut found) = found else {
            return Ok(None);
        };
        let is_same = file.is_same(&found);
        if !is_same && let Some(content) = &found.content {
            let place = self.dir.recorded_files();
            list.keep_copy(self.dir, content)
                .map_err(io_error(&place))?;
        }
        if list.remember(path, &found) && is_same {
            return Ok(Some(None));
        }
        found.hash = found.content_id();
        found.content = None;
        Ok(Some(Some(Found::File(found))))
    }

    pub(super) fn note(&self) -> Result<Option<Note>, ChangesError> {
        read_json(&self.place().join(NAME))
    }

    /// Records which of the recorded files are different now, except those that
    /// the line names. Returns the files that changed during so many commands in
    /// a row that they are not looked at any more.
    pub(super) fn record_during(
        &self,
        note: Note,
        named: &HashSet<PathBuf>,
        actor: &Actor,
        command: &RecordId,
    ) -> Result<Vec<PathBuf>, ChangesError> {
        let mut different = note.compared;
        different.retain(|(path, values, _)| {
            !named.contains(Path::new(path)) && hash(Stat::of(path.as_ref())) != *values
        });
        // So it is usually, and then the list is not needed.
        if different.is_empty() {
            return Ok(Vec::new());
        }
        different.sort_by(|(a, ..), (b, ..)| a.cmp(b));
        let lock = self.dir.recording_lock();
        let _recording = deletion::recording(self.dir).map_err(io_error(&lock))?;
        // Two commands that end at the same moment come one after the other, so
        // that the second one sees what the first one has recorded. Without the
        // lock, it still records the change.
        let _one_by_one = recorded_files::one_by_one(self.dir);
        let list = RecordedFiles::load(self.dir, self.session)?;
        let mut seen = note.seen;
        let meanwhile = self.meanwhile(&list, &different, command, note.start);

        let mut budget = Budget(BUDGET as u64);
        let mut rules = self.lazy_rules();
        let mut changes = Vec::new();
        for (path, _, record) in different {
            let file = list.files().get(&path);
            let mut before = seen.remove(&path);
            // Someone else can have recorded a change since then. What it was after
            // that is the version before the rest.
            if file.is_none_or(|file| file.id != record) {
                match &meanwhile {
                    Some(meanwhile) if meanwhile.knows(&path) => {
                        self.repeat(meanwhile, &path, &record, before.take(), actor, command)?;
                    }
                    Some(_) => {}
                    None => before = None,
                }
            }
            // It was deleted in the meantime, and that was recorded, or the user
            // does not want it in the records any more.
            let Some(file) = file else {
                continue;
            };
            let mut after = rules.look(path.as_ref())?;
            if let Found::File(file) = &mut after {
                if file.skipped == Some(Skipped::NoContent) {
                    continue;
                }
                if file.content.is_some() && !budget.allows(&file.stat) {
                    file.hash = file.content_id();
                    file.content = None;
                    file.skipped = Some(Skipped::TooLarge);
                }
            }
            let (before, blob) = self.version_before(file, before, &after);
            if let Some(mut change) = compare(path.into(), before, after, note.start) {
                if let Some(before) = &mut change.before {
                    before.state.blob = blob;
                }
                changes.push(change);
            }
        }
        let is_busy = |change: &&Changed| {
            let before = change.before.as_ref().map(FoundFile::state_with_blob);
            list.becomes_busy(&change.path, before.as_ref())
        };
        let busy = changes.iter().filter(is_busy);
        let busy = busy.map(|change| change.path.clone()).collect();
        self.record(
            &changes,
            actor,
            Some(command),
            None,
            Some(&HowFound::During),
        )?;
        Ok(busy)
    }

    /// What others recorded about these files since the command started. Nothing
    /// if nobody did, which is the usual case, and takes no time.
    fn meanwhile<'a>(
        &'a self,
        list: &RecordedFiles,
        different: &[(String, u64, RecordId)],
        command: &'a RecordId,
        start: Duration,
    ) -> Option<Meanwhile<'a>> {
        let removed = Removed::load(self.dir).ok()?;
        let paths: HashSet<&str> = different
            .iter()
            .filter(|(path, _, record)| {
                let file = list.files().get(path);
                file.is_none_or(|file| file.id != *record) && !removed.contains(Path::new(path))
            })
            .map(|(path, ..)| path.as_str())
            .collect();
        if paths.is_empty() {
            return None;
        }
        let root = session::root(self.dir, self.session).ok()?;
        // Without it, the command still gets what nobody has recorded.
        Meanwhile::read(self.dir, &root, command, start, &paths).ok()
    }

    /// Records the changes of others once more, with this command.
    fn repeat(
        &self,
        meanwhile: &Meanwhile,
        path: &str,
        newest: &RecordId,
        seen: Option<Found>,
        actor: &Actor,
        command: &RecordId,
    ) -> Result<(), ChangesError> {
        let mut content = None;
        let seen = match seen {
            None => None,
            Some(Found::File(file)) => {
                let hash = file.hash.filter(|_| file.skipped.is_none());
                content = hash.clone();
                Some(Some(FileState {
                    blob: hash,
                    ..file.state
                }))
            }
            Some(_) => Some(None),
        };
        let mut pieces = meanwhile.pieces(path, newest, seen);
        for piece in &mut pieces {
            let (Some(before), Some(hash)) = (&mut piece.before, &content) else {
                continue;
            };
            // Nobody has recorded this version so far.
            if before.blob.as_ref() == Some(hash) && !self.save_seen(path, hash)? {
                before.blob = None;
                piece.skipped = Some(Skipped::TooLarge);
            }
        }
        for piece in pieces {
            let time = piece.time;
            let details = Details::File(piece.into_change(command, path));
            let session = self.session.clone();
            session::append_earlier(self.dir, session, time, actor.clone(), details)?;
        }
        Ok(())
    }

    /// Commits what the file was before the command. Returns whether it is in the
    /// repository now.
    fn save_seen(&self, path: &str, hash: &str) -> Result<bool, ChangesError> {
        let repo = Repo::new(self.dir.repo());
        if repo.content(hash).is_ok() {
            return Ok(true);
        }
        let Some(seen) = recorded_files::copy(self.dir, hash) else {
            return Ok(false);
        };
        let root = session::root(self.dir, self.session)?;
        let store = Store::new(self.dir, &root);
        store.save_earlier(Path::new(path), &seen)?;
        Ok(true)
    }

    /// What the file was before the command, and the ID of its content if that
    /// is in the repository already.
    fn version_before(
        &self,
        file: &Recorded,
        seen: Option<Found>,
        after: &Found,
    ) -> (Found, Option<String>) {
        let recorded = file.state.blob.clone();
        match seen {
            Some(Found::File(mut seen)) => {
                let is_recorded = seen.hash.is_some() && seen.hash == recorded;
                if !is_recorded && seen.skipped.is_none() {
                    let hash = seen.hash.as_deref().unwrap_or_default();
                    seen.content = recorded_files::copy(self.dir, hash);
                    if seen.content.is_none() {
                        // The records were deleted in the meantime, or the
                        // command ran for more than a day.
                        seen.skipped = Some(Skipped::TooLarge);
                    }
                }
                (Found::File(seen), recorded.filter(|_| is_recorded))
            }
            Some(found) => (found, None),
            None => {
                let now = match after {
                    Found::File(after) => Some(after.stat.clone()),
                    _ => None,
                };
                let before = FoundFile {
                    // Without both, it is gone, and the values do not matter.
                    stat: file.stat.clone().or(now).unwrap_or_default(),
                    state: FileState {
                        blob: None,
                        ..file.state.clone()
                    },
                    skipped: file.skipped.clone(),
                    content: None,
                    hash: file.content_id().cloned(),
                };
                (Found::File(Box::new(before)), recorded)
            }
        }
    }
}

fn has_copy(changes: &Changes, file: &FoundFile) -> bool {
    let hash = file.hash.as_deref();
    hash.is_some_and(|hash| recorded_files::has_copy(changes.dir, hash))
}
