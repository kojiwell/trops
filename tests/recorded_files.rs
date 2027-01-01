//! The list of the files that were recorded, which is kept next to the logs.

mod common;

use std::collections::BTreeMap;
use std::fs::{self, File, FileTimes, OpenOptions};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use common::repo::{Stopper, copy_of, run, shared, snapshot, text};
use common::{Host, SHELLS};
use serde_json::{Value, json};
use trops::config::TropsDir;
use trops::files::{FoundFile, Stat};
use trops::history;
use trops::record::{FileState, RecordId, SessionId, Skipped};
use trops::recorded_files::{LIMIT, Recorded, RecordedFiles};
use trops::removed::Removed;
use trops::versions;

struct Setup {
    host: Host,
    dir: TropsDir,
    session: SessionId,
}

impl Setup {
    fn new() -> Self {
        Self::with(Host::new())
    }

    fn with(host: Host) -> Self {
        let dir = TropsDir::from_env(Some(host.dir().into()), None).unwrap();
        let session = start(&host, &[]);
        Self { host, dir, session }
    }

    fn path(&self, name: &str) -> String {
        // The shell knows the real path. `/var` is a link on macOS.
        let path = self.host.home.path().canonicalize().unwrap().join(name);
        path.to_str().unwrap().to_owned()
    }

    fn write(&self, name: &str, content: &str) -> String {
        fs::write(self.path(name), content).unwrap();
        self.path(name)
    }

    fn load(&self) -> RecordedFiles {
        RecordedFiles::load(&self.dir, &self.session).unwrap()
    }

    /// The list as it is now, and keeps it.
    fn list(&self) -> BTreeMap<String, Recorded> {
        let files = self.load();
        let list = sorted(&files);
        files.keep().unwrap();
        list
    }

    fn place(&self) -> PathBuf {
        let mut lists = fs::read_dir(self.dir.recorded_files())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|end| end == "json"));
        let place = lists.next().unwrap();
        assert!(lists.next().is_none());
        place
    }

    fn log(&self) -> PathBuf {
        self.dir.live_log(&self.session)
    }

    /// Adds the record of a change to a log, as any version of trops does.
    fn append(&self, session: &SessionId, number: u64, path: &str, more: Value) {
        add_line(
            &self.dir.live_log(session),
            &record(session, number, path, more),
        );
    }

    /// The same list, made from all logs.
    fn expected(&self) -> BTreeMap<String, FileState> {
        let logs = history::logs_of_this_host(&self.dir).unwrap();
        let root = trops::session::root(&self.dir, &self.session).unwrap();
        let removed = Removed::load(&self.dir).unwrap();
        versions::last_of_each(&logs, &root)
            .into_iter()
            .filter(|(path, entry)| {
                entry.file.skipped != Some(Skipped::NoContent) && !removed.contains(Path::new(path))
            })
            .filter_map(|(path, entry)| Some((path.to_owned(), entry.file.after.clone()?)))
            .collect()
    }

    #[track_caller]
    fn assert_is_right(&self) {
        let list = self.list();
        let states: BTreeMap<_, _> = list.into_iter().map(|(p, file)| (p, file.state)).collect();
        assert_eq!(states, self.expected());
    }
}

fn sorted(files: &RecordedFiles) -> BTreeMap<String, Recorded> {
    files.files().clone().into_iter().collect()
}

fn start(host: &Host, args: &[&str]) -> SessionId {
    let args = [&["on", "--print-session"], args].concat();
    run(host, &args).trim().parse().unwrap()
}

fn record(session: &SessionId, number: u64, path: &str, more: Value) -> String {
    let state = json!({"blob": format!("{number:040x}"), "owner": "user1", "group": "user1", "mode": "0644"});
    let mut line = json!({
        "v": 1, "id": format!("{session}-{number}"), "time": "2026-12-24T01:02:03.5Z",
        "kind": "file", "actor": {"type": "human"}, "tags": [],
        "path": path, "change": "modified", "before": null, "after": state,
    });
    for (name, value) in more.as_object().unwrap() {
        line[name] = value.clone();
    }
    line.to_string() + "\n"
}

fn add_line(path: &Path, line: &str) {
    let mut file = OpenOptions::new().append(true).open(path).unwrap();
    file.write_all(line.as_bytes()).unwrap();
}

fn set_time(path: &Path, time: SystemTime) {
    let file = File::options().append(true).open(path).unwrap();
    file.set_times(FileTimes::new().set_modified(time)).unwrap();
}

#[test]
fn every_way_to_record_a_file_is_found() {
    for shell in SHELLS {
        let setup = Setup::new();
        assert!(setup.list().is_empty());
        let edited = setup.write("edited", "1");
        let add = |setup: &Setup, lines: &str| {
            setup.host.shell(shell, &format!("trops on\n{lines}"));
            setup.assert_is_right();
        };
        add(&setup, "echo 1 >by-command");
        add(&setup, "trops capture -- cp by-command by-capture");
        add(&setup, "echo 1 | cat >/dev/null; trops add edited");
        add(
            &setup,
            "trops record-file --before edited; printf 2 >e; cat e | dd of=edited 2>/dev/null; trops record-file edited",
        );
        let list = setup.list();
        for name in ["by-command", "by-capture", "edited"] {
            assert!(list.contains_key(&setup.path(name)), "{shell}: {name}");
        }
        // The state is the recorded one, with the record that it is from.
        let file = &list[&edited];
        let blob = trops::git::blob_id(b"2");
        assert_eq!(file.state.blob.as_ref(), Some(&blob));
        assert_eq!((&file.skipped, &file.stat), (&None, &None));
        let shown = run(&setup.host, &["show", &file.id.to_string()]);
        assert!(shown.contains("edited"), "{shown}");

        // A deleted file is not there any more, until it is there again.
        add(&setup, "rm by-command");
        assert!(!setup.list().contains_key(&setup.path("by-command")));
        add(&setup, "echo 2 >by-command");
        assert!(setup.list().contains_key(&setup.path("by-command")));
    }
}

#[test]
fn only_this_user_can_read_it() {
    let setup = Setup::new();
    setup.append(&setup.session, 2, "/f", json!({}));
    setup.list();
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&setup.place()), 0o600);
    assert_eq!(mode(&setup.dir.recorded_files()), 0o700);
}

#[test]
fn it_has_what_was_recorded_without_content() {
    let setup = Setup::new();
    let id = &setup.session;
    let no_blob = json!({"owner": "root", "group": "root", "mode": "0600"});
    for (number, skipped) in [
        (2, "secret"),
        (3, "unreadable"),
        (4, "too-large"),
        (5, "new"),
    ] {
        let more = json!({"skipped": skipped, "after": no_blob});
        setup.append(id, number, &format!("/{skipped}"), more);
    }
    let list = setup.list();
    assert_eq!(list.len(), 4);
    assert_eq!(list["/secret"].skipped, Some(Skipped::Secret));
    assert_eq!(list["/new"].skipped, Some(Skipped::Other("new".into())));
    assert_eq!(list["/secret"].state.mode, "0600");

    // The user wants no content of it, also if it was recorded before.
    let more = json!({"skipped": "no-content", "after": no_blob});
    setup.append(id, 6, "/secret", more);
    assert!(!setup.list().contains_key("/secret"));
    setup.assert_is_right();
}

#[test]
fn each_workspace_has_its_own() {
    let setup = Setup::new();
    setup.host.setup(&["--workspace", "lab"]);
    let other = start(&setup.host, &["lab"]);
    setup.append(&setup.session, 2, "/here", json!({}));
    setup.append(&other, 2, "/there", json!({}));
    let keys = |session: &SessionId| {
        let files = RecordedFiles::load(&setup.dir, session).unwrap();
        let keys: Vec<String> = files.files().keys().cloned().collect();
        files.keep().unwrap();
        keys
    };
    for _ in 0..2 {
        assert_eq!(keys(&setup.session), ["/here"]);
        assert_eq!(keys(&other), ["/there"]);
    }
    let lists = fs::read_dir(setup.dir.recorded_files()).unwrap();
    let names = lists.map(|entry| entry.unwrap().path());
    assert_eq!(
        names
            .filter(|path| path.extension() == Some("json".as_ref()))
            .count(),
        2
    );
}

#[test]
fn the_newest_record_counts_in_whatever_order_they_are_read() {
    let setup = Setup::new();
    let other = start(&setup.host, &[]);
    setup.append(
        &setup.session,
        2,
        "/f",
        json!({"time": "2026-12-24T01:00:05Z"}),
    );
    assert_eq!(
        setup.list()["/f"].id.to_string(),
        format!("{}-2", setup.session)
    );
    // It is older, but it is only found now.
    setup.append(&other, 2, "/f", json!({"time": "2026-12-24T01:00:04Z"}));
    assert_eq!(
        setup.list()["/f"].id.to_string(),
        format!("{}-2", setup.session)
    );
    setup.append(&other, 3, "/f", json!({"time": "2026-12-24T01:00:06Z"}));
    assert_eq!(setup.list()["/f"].id.to_string(), format!("{other}-3"));
    setup.assert_is_right();
}

#[test]
fn a_line_that_is_being_written_is_read_later() {
    let setup = Setup::new();
    setup.append(&setup.session, 2, "/one", json!({}));
    setup.list();
    let line = record(&setup.session, 3, "/two", json!({}));
    let (start, end) = line.split_at(40);
    add_line(&setup.log(), start);
    assert_eq!(setup.list().len(), 1);
    add_line(&setup.log(), end);
    assert_eq!(setup.list().len(), 2);
    setup.assert_is_right();
}

#[test]
fn a_list_that_does_not_fit_is_made_again() {
    let setup = Setup::new();
    let other = start(&setup.host, &[]);
    for number in 2..6 {
        setup.append(&setup.session, number, &format!("/{number}"), json!({}));
    }
    setup.append(&other, 2, "/other", json!({}));
    setup.list();
    let place = setup.place();
    let good = fs::read(&place).unwrap();

    // Broken, cut off, empty, or from another version.
    let changed = |name: &str, value: Value| {
        let mut list: Value = serde_json::from_slice(&good).unwrap();
        list["files"] = json!({});
        list[name] = value;
        serde_json::to_vec(&list).unwrap()
    };
    for broken in [
        b"{".to_vec(),
        good[..good.len() / 2].to_vec(),
        Vec::new(),
        vec![0; 100],
        changed("format", json!(0)),
        changed(
            "root",
            json!({"host": "host9", "user": "user9", "workspace": null}),
        ),
    ] {
        fs::write(&place, broken).unwrap();
        setup.assert_is_right();
        assert_eq!(setup.list().len(), 5);
    }

    // The logs were changed by hand: shorter, the same length, longer, another
    // file in its place, or gone.
    let log = setup.log();
    let text = fs::read_to_string(&log).unwrap();
    let first_two: String = text.split_inclusive('\n').take(2).collect();
    let last = record(&setup.session, 7, "/7", json!({}));
    for changed in [
        first_two.clone(),
        text.clone(),
        text.replace("/5\"", "/6\""),
        text.replace("/5\"", "/8\"") + &last,
    ] {
        fs::write(&log, &changed).unwrap();
        setup.assert_is_right();
    }
    let new = log.with_extension("new");
    fs::write(&new, text.replace("/2\"", "/9\"") + &last + &last).unwrap();
    fs::rename(&new, &log).unwrap();
    setup.assert_is_right();
    assert!(setup.list().contains_key("/9"));
    fs::remove_file(setup.dir.live_log(&other)).unwrap();
    setup.assert_is_right();
    assert!(!setup.list().contains_key("/other"));
}

#[test]
fn what_an_older_version_removed_is_gone() {
    let setup = Setup::new();
    let kept = setup.write("kept", "1");
    let secret = setup.write("plum-words", "1");
    let add = |path: &str| {
        let lines = format!("trops on\ntrops add {path}");
        setup.host.shell("bash", &lines);
    };
    add(&kept);
    add(&secret);
    setup.list();
    let old = fs::read(setup.place()).unwrap();
    assert!(text(&old).contains("plum-words"));
    run(&setup.host, &["remove", "--yes", &secret]);
    // It does not know this list. The log has also grown since then.
    let place = setup.dir.recorded_files();
    fs::create_dir_all(&place).unwrap();
    fs::write(place.join("x"), "").unwrap();
    setup.list();
    fs::write(setup.place(), old).unwrap();
    add(&kept);
    assert_eq!(setup.list().keys().collect::<Vec<_>>(), [&kept]);
    assert!(!text(&fs::read(setup.place()).unwrap()).contains("plum-words"));
}

#[test]
fn nothing_is_left_of_what_was_removed() {
    for is_directory in [false, true] {
        let setup = Setup::new();
        fs::create_dir(setup.path("plum-words")).unwrap();
        let secret = setup.write("plum-words/f", "1");
        let kept = setup.write("kept", "1");
        setup.host.shell(
            "bash",
            &format!("trops on\ntrops add {secret}\ntrops add {kept}"),
        );
        assert_eq!(setup.list().len(), 2);
        // Someone who was stopped has left this.
        let half = setup.place().with_extension("new");
        fs::copy(setup.place(), &half).unwrap();

        // Someone read the logs before, and keeps the list only now.
        let item = if is_directory {
            setup.path("plum-words")
        } else {
            secret.clone()
        };
        let args = ["remove", "--yes", &item];
        let early = setup.load();
        let host = &setup.host;
        std::thread::scope(|scope| {
            let remove = scope.spawn(move || run(host, &args));
            std::thread::sleep(Duration::from_millis(300));
            assert!(!remove.is_finished());
            early.keep().unwrap();
            remove.join().unwrap();
        });
        for (path, content) in snapshot(host) {
            // That the file is not recorded any more is known.
            if !path.ends_with("state/removed.json") {
                let found = text(&content).contains("plum-words");
                let is_line = text(&content).contains("trops add");
                assert!(!found || is_line, "{}", path.display());
            }
        }
        assert_eq!(setup.list().keys().collect::<Vec<_>>(), [&kept]);
        setup.assert_is_right();

        // It is recorded again when the user asks for it.
        host.shell("bash", &format!("trops on\ntrops add {secret}"));
        assert_eq!(setup.list().len(), 2);
        setup.assert_is_right();
    }
}

#[test]
fn a_record_that_was_deleted_by_its_id_leaves_the_list_right() {
    let setup = Setup::new();
    setup.host.shell("bash", "trops on\necho plum-words >f");
    let list = setup.list();
    let [(_, file)] = list.iter().collect::<Vec<_>>()[..] else {
        panic!("{list:?}");
    };
    let command = RecordId {
        session: file.id.session.clone(),
        number: file.id.number - 1,
    };
    run(&setup.host, &["remove", "--yes", &command.to_string()]);
    assert!(!setup.dir.recorded_files().exists());
    assert_eq!(setup.list(), list);
}

/// While records are deleted, the list is still read, but not kept.
#[test]
fn a_deletion_that_goes_on_does_not_stop_a_command() {
    let setup = Setup::new();
    setup.append(&setup.session, 2, "/f", json!({}));
    let lock = OpenOptions::new()
        .create(true)
        .append(true)
        .open(setup.dir.recording_lock())
        .unwrap();
    lock.lock().unwrap();
    assert_eq!(setup.list().len(), 1);
    assert!(!setup.dir.recorded_files().exists());
    drop(lock);
    assert_eq!(setup.list().len(), 1);
    setup.place();
}

#[test]
fn a_deletion_that_was_stopped_leaves_nothing_either() {
    let (_place, remote) = shared();
    let setup = Setup::with(Host::named("host1", &remote));
    let secret = setup.write("plum-words", "1");
    setup
        .host
        .shell("bash", &format!("trops on\ntrops add {secret}"));
    setup.list();
    let stopper = Stopper::new();
    let mut stops = 0;
    for at in (1..40).step_by(4) {
        let copy = Setup {
            host: copy_of(&setup.host),
            dir: setup.dir.clone(),
            session: setup.session.clone(),
        };
        let dir = TropsDir::from_env(Some(copy.host.dir().into()), None).unwrap();
        let copy = Setup { dir, ..copy };
        let args = ["remove", "--yes", &secret];
        stops += usize::from(stopper.run(&copy.host, &args, "", at, "before"));
        // Work goes on before it is finished.
        copy.list();
        run(&copy.host, &args);
        assert!(!copy.dir.recorded_files().exists() || copy.list().is_empty());
        assert!(copy.list().is_empty());
        copy.assert_is_right();
    }
    assert!(stops > 2, "{stops}");
}

#[test]
fn many_can_record_and_read_at_the_same_time() {
    let setup = Setup::new();
    let sessions: Vec<SessionId> = (0..6).map(|_| start(&setup.host, &[])).collect();
    let setup = &setup;
    std::thread::scope(|scope| {
        for (index, session) in sessions.iter().enumerate() {
            scope.spawn(move || {
                for number in 2..60 {
                    // Some of the files are changed by all.
                    let name = match number % 3 {
                        0 => "/shared".to_owned(),
                        _ => format!("/{index}/{}", number % 20),
                    };
                    let time = trops::session::now();
                    setup.append(session, number, &name, json!({"time": time.to_string()}));
                    let files = RecordedFiles::load(&setup.dir, session).unwrap();
                    // The own record is always there, or a newer one.
                    let found = &files.files()[&name];
                    assert!(found.time >= time, "{found:?}");
                    files.keep().unwrap();
                }
            });
        }
    });
    setup.assert_is_right();
    assert_eq!(setup.list().len(), 6 * 20 + 1);
}

#[test]
fn a_list_that_cannot_be_kept_stops_nothing() {
    let setup = Setup::new();
    // Nothing can be written there.
    fs::write(setup.dir.recorded_files(), "").unwrap();
    setup.host.shell("bash", "trops on\necho 1 >f");
    let files = setup.load();
    assert!(files.files().contains_key(&setup.path("f")));
    assert!(files.keep().is_err());

    fs::remove_file(setup.dir.recorded_files()).unwrap();
    setup.list();
    // Someone else writes it now, or was stopped in between.
    let half = setup.place().with_extension("new");
    fs::write(&half, "{").unwrap();
    setup.host.shell("bash", "trops on\necho 1 >g");
    setup.assert_is_right();
    assert!(!half.exists());
}

/// What is at the path now, with the content ID instead of the content.
fn look(path: &str, skipped: Option<Skipped>) -> FoundFile {
    let content = fs::read(path).unwrap();
    let metadata = fs::metadata(path).unwrap();
    FoundFile {
        stat: Stat::of(path.as_ref()).unwrap(),
        state: FileState {
            blob: None,
            owner: "user1".into(),
            group: "user1".into(),
            mode: format!("{:04o}", metadata.permissions().mode() & 0o7777),
        },
        skipped,
        hash: Some(trops::git::blob_id(&content)),
        content: None,
    }
}

#[test]
fn what_was_compared_is_remembered_until_the_next_record() {
    let setup = Setup::new();
    let path = setup.write("f", "1");
    let state = json!({"blob": trops::git::blob_id(b"1"), "owner": "user1", "group": "user1", "mode": "0644"});
    setup.append(&setup.session, 2, &path, json!({"after": state}));
    let remember = || {
        let mut files = setup.load();
        let found = look(&path, None);
        let is_known = files.remember(&path, &found);
        assert!(!files.remember("/unknown", &found));
        files.keep().unwrap();
        (is_known, setup.list().remove(&path).unwrap())
    };
    let wait = || std::thread::sleep(Duration::from_millis(40));
    // It could change once more at the same moment.
    fs::write(&path, "1").unwrap();
    let (is_known, file) = remember();
    assert!(!is_known && file.stat.is_none() && file.differs.is_none());
    wait();
    let (is_known, file) = remember();
    assert!(is_known && file.differs.is_none());
    assert_eq!(file.stat, Stat::of(path.as_ref()));

    // A difference is remembered next to what was recorded.
    let recorded = file.stat;
    fs::write(&path, "2").unwrap();
    wait();
    let (is_known, file) = remember();
    assert!(is_known);
    assert_eq!(file.stat, recorded);
    assert_eq!(file.differs.unwrap().hash, Some(trops::git::blob_id(b"2")));

    setup.append(&setup.session, 3, "/g", json!({}));
    assert!(setup.list()[&path].stat.is_some());
    setup.append(&setup.session, 4, &path, json!({}));
    let file = &setup.list()[&path];
    assert!(file.stat.is_none() && file.differs.is_none());
}

#[test]
fn the_files_that_changed_last_are_kept() {
    let setup = Setup::new();
    let mut lines = String::new();
    let count = LIMIT as u64 + 50;
    for number in 2..2 + count {
        let time = format!("2026-12-24T01:{:02}:{:02}Z", number / 60, number % 60);
        let path = format!("/{number}");
        lines += &record(&setup.session, number, &path, json!({"time": time}));
    }
    add_line(&setup.log(), &lines);
    for _ in 0..2 {
        let files = setup.load();
        assert!(files.is_cut());
        assert_eq!(files.files().len(), LIMIT);
        assert!(!files.files().contains_key("/51") && files.files().contains_key("/52"));
        files.keep().unwrap();
    }
    let more = json!({"time": "2026-12-24T02:00:00Z"});
    setup.append(&setup.session, 2 + count, "/new", more);
    let files = setup.load();
    assert!(files.is_cut() && files.files().len() == LIMIT);
    assert!(!files.files().contains_key("/52") && files.files().contains_key("/new"));
}

/// Most logs are of sessions that ended long ago.
#[test]
fn a_log_that_was_quiet_for_long_is_looked_at_now_and_then() {
    let setup = Setup::new();
    let quiet = start(&setup.host, &[]);
    setup.append(&quiet, 2, "/f", json!({}));
    let log = setup.dir.live_log(&quiet);
    set_time(&log, SystemTime::now() - Duration::from_secs(3 * 86_400));
    assert_eq!(setup.list().len(), 1);
    setup.append(&quiet, 3, "/g", json!({}));
    assert_eq!(setup.list().len(), 1);

    // The session itself looks at it, and then the others do so too.
    let own = RecordedFiles::load(&setup.dir, &quiet).unwrap();
    assert_eq!(own.files().len(), 2);
    own.keep().unwrap();
    setup.append(&quiet, 4, "/h", json!({}));
    assert_eq!(setup.list().len(), 3);

    // Without that, it takes some minutes.
    set_time(&log, SystemTime::now() - Duration::from_secs(3 * 86_400));
    setup.list();
    fs::remove_file(setup.place()).unwrap();
    setup.list();
    setup.append(&quiet, 5, "/i", json!({}));
    assert_eq!(setup.list().len(), 3);
    for age in [-3600, 3600] {
        let mut list: Value = serde_json::from_slice(&fs::read(setup.place()).unwrap()).unwrap();
        let time = list["looked_at_all"]["secs"].as_i64().unwrap();
        list["looked_at_all"]["secs"] = json!(time + age);
        fs::write(setup.place(), list.to_string()).unwrap();
        assert_eq!(setup.list().len(), 4, "{age}");
        setup.assert_is_right();
    }
}
