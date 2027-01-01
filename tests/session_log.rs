//! Writes real log files and reads them back.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command as Process;

use tempfile::TempDir;
use trops::record::{
    Actor, Change, Command, Details, FileChange, FileState, Note, Output, Session, Skipped, Tag,
};
use trops::session_log::{Entry, LogError, SessionLog, read};

const ID: &str = "k7m2q9x4";

fn entry(details: Details) -> Entry {
    Entry {
        time: "2026-12-24T01:02:03Z".parse().unwrap(),
        actor: Actor::Human,
        tags: vec!["app#12".into()],
        details,
    }
}

fn note(text: &str) -> Entry {
    entry(Details::Note(Note { text: text.into() }))
}

fn session() -> Session {
    Session {
        host: "host1".into(),
        workspace: Some("work".into()),
        user: "user1".into(),
        parent: Some("p3w8d5nh".parse().unwrap()),
        ssh_from: None,
    }
}

fn new_log(dir: &TempDir) -> (SessionLog, PathBuf) {
    let path = dir.path().join("k7m2q9x4.jsonl");
    let first = entry(Details::Session(session()));
    let log = SessionLog::create(
        &path,
        ID.parse().unwrap(),
        first.time,
        first.actor,
        first.tags,
        session(),
    )
    .unwrap();
    (log, path)
}

fn add_raw(path: &Path, text: &str) {
    let mut file = OpenOptions::new().append(true).open(path).unwrap();
    file.write_all(text.as_bytes()).unwrap();
}

fn numbers(path: &Path) -> Vec<u64> {
    let records = read(path).unwrap().records;
    records.iter().map(|record| record.id.number).collect()
}

#[test]
fn every_kind_is_written_and_read_back() {
    let dir = TempDir::new().unwrap();
    let (log, path) = new_log(&dir);
    let state = |blob: Option<&str>| FileState {
        blob: blob.map(Into::into),
        owner: "root".into(),
        group: "root".into(),
        mode: "0644".into(),
    };
    let command = "k7m2q9x4-2".parse().unwrap();
    let mut entries = vec![
        entry(Details::Command(Command {
            cwd: "/home/user1".into(),
            command: "printf 'a  \"b\"\n\\t' > *.txt # 日本語".into(),
            exit: 130,
            ms: Some(41200),
        })),
        entry(Details::File(FileChange {
            of: Some("k7m2q9x4-2".parse().unwrap()),
            found: None,
            cwd: None,
            path: "/etc/hosts".into(),
            change: Change::Modified,
            skipped: None,
            before: Some(state(Some("3f1a9c2e"))),
            after: Some(state(Some("b70d51e8"))),
        })),
        entry(Details::File(FileChange {
            of: None,
            found: None,
            cwd: Some("/home/user1".into()),
            path: "/etc/shadow".into(),
            change: Change::Created,
            skipped: Some(Skipped::Secret),
            before: None,
            after: Some(state(None)),
        })),
        entry(Details::Output(Output {
            of: command,
            blob: "91c4e07a".into(),
            bytes: 5120,
            omitted: 10,
            masked: 1,
        })),
        note("The cause was the name lookup."),
        entry(Details::Tag(Tag {
            of: ID.parse().unwrap(),
            add: vec!["app#13".into()],
            remove: Vec::new(),
            cancels: Vec::new(),
            through: Some(format!("{ID}-6").parse().unwrap()),
        })),
        entry(Details::Tag(Tag {
            of: ID.parse().unwrap(),
            add: Vec::new(),
            remove: vec!["app#13".into()],
            cancels: vec![format!("{ID}-8").parse().unwrap()],
            through: Some(format!("{ID}-8").parse().unwrap()),
        })),
    ];
    entries[4].actor = Actor::Ai {
        tool: "some-agent".into(),
    };

    for (index, entry) in entries.iter().enumerate() {
        let id = log.append(entry.clone()).unwrap();
        assert_eq!(id.to_string(), format!("{ID}-{}", index + 2));
    }

    let contents = read(&path).unwrap();
    assert_eq!(contents.unreadable, []);
    assert_eq!(contents.records[0].details, Details::Session(session()));
    let read_back: Vec<Entry> = contents.records[1..]
        .iter()
        .map(|record| Entry {
            time: record.time,
            actor: record.actor.clone(),
            tags: record.tags.clone(),
            details: record.details.clone(),
        })
        .collect();
    assert_eq!(read_back, entries);
}

/// Older versions of trops did not write the directory of a file.
#[test]
fn a_file_without_a_directory_is_read_and_would_be_written_the_same() {
    let old = concat!(
        r#"{"v":1,"id":"k7m2q9x4-2","time":"2026-12-24T01:02:03Z","kind":"file","#,
        r#""actor":{"type":"human"},"tags":[],"path":"/f","change":"deleted","#,
        r#""before":{"owner":"a","group":"a","mode":"0644"},"after":null}"#,
    );
    let record: trops::record::Record = serde_json::from_str(old).unwrap();
    assert!(matches!(&record.details, Details::File(file) if file.cwd.is_none()));
    assert_eq!(serde_json::to_string(&record).unwrap(), old);
}

/// The sample is also shown in the book, so this keeps the book correct.
#[test]
fn the_sample_log_is_read_and_would_be_written_the_same() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/examples/k7m2q9x4.jsonl");
    let contents = read(&path).unwrap();

    assert_eq!(contents.unreadable, []);
    assert_eq!(numbers(&path), [1, 2, 3, 4, 5, 6]);
    let written: String = contents
        .records
        .iter()
        .map(|record| serde_json::to_string(record).unwrap() + "\n")
        .collect();
    assert_eq!(written, fs::read_to_string(&path).unwrap());
}

#[test]
fn a_half_written_last_line_does_no_harm() {
    let dir = TempDir::new().unwrap();
    let (log, path) = new_log(&dir);
    log.append(note("before")).unwrap();
    add_raw(&path, r#"{"v":1,"id":"k7m2q9x4-3","time":"2026-"#);

    let contents = read(&path).unwrap();
    assert_eq!(contents.records.len(), 2);
    assert_eq!(contents.unreadable[0].line, 3);

    log.append(note("after")).unwrap();
    log.append(note("later")).unwrap();
    assert_eq!(numbers(&path), [1, 2, 3, 4]);
    assert_eq!(read(&path).unwrap().unreadable.len(), 1);
}

#[test]
fn a_last_line_without_a_line_break_keeps_its_number() {
    let dir = TempDir::new().unwrap();
    let (log, path) = new_log(&dir);
    log.append(note("whole")).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    fs::write(&path, text.trim_end()).unwrap();

    log.append(note("next")).unwrap();

    assert_eq!(numbers(&path), [1, 2, 3]);
    assert_eq!(read(&path).unwrap().unreadable, []);
}

#[test]
fn a_long_broken_line_does_not_hide_the_last_number() {
    let dir = TempDir::new().unwrap();
    let (log, path) = new_log(&dir);
    log.append(note(&"x".repeat(100_000))).unwrap();
    add_raw(&path, &"y".repeat(50_000));

    log.append(note("next")).unwrap();

    assert_eq!(numbers(&path), [1, 2, 3]);
}

#[test]
fn a_newer_log_can_still_be_read() {
    let dir = TempDir::new().unwrap();
    let (log, path) = new_log(&dir);
    add_raw(
        &path,
        concat!(
            r#"{"v":2,"id":"k7m2q9x4-2","time":"2026-12-24T01:02:03Z","kind":"note","#,
            r#""actor":{"type":"human","mood":"good"},"tags":[],"text":"hi","color":"red"}"#,
            "\n",
            r#"{"v":2,"id":"k7m2q9x4-3","time":"2026-12-24T01:02:03Z","kind":"dream","#,
            r#""actor":{"type":"human"},"tags":[]}"#,
            "\n",
        ),
    );

    // The number of the unknown record is taken, even though it is not shown.
    assert_eq!(log.append(note("next")).unwrap().number, 4);
    let contents = read(&path).unwrap();
    assert_eq!(numbers(&path), [1, 2, 4]);
    assert_eq!(contents.unreadable.len(), 1);
    assert!(contents.unreadable[0].reason.contains("dream"));
}

#[test]
fn a_session_starts_only_once() {
    let dir = TempDir::new().unwrap();
    let (log, path) = new_log(&dir);

    let second = log.append(entry(Details::Session(session())));
    assert!(matches!(second, Err(LogError::SecondSession)));

    let first = entry(Details::Session(session()));
    let again = SessionLog::create(
        &path,
        ID.parse().unwrap(),
        first.time,
        first.actor,
        first.tags,
        session(),
    );
    assert!(matches!(again, Err(LogError::Io { .. })));
    assert_eq!(numbers(&path), [1]);
}

#[test]
fn a_log_of_another_session_is_refused() {
    let dir = TempDir::new().unwrap();
    let (_, path) = new_log(&dir);

    let wrong = SessionLog::open(&path, "r9t4c2vb".parse().unwrap());

    assert!(matches!(
        wrong.append(note("lost")),
        Err(LogError::NoRecord { .. })
    ));
}

#[test]
fn only_the_user_can_read_a_log() {
    let dir = TempDir::new().unwrap();
    let (_, path) = new_log(&dir);

    let mode = fs::metadata(&path).unwrap().permissions().mode();

    assert_eq!(mode & 0o077, 0);
}

const WRITER_LOG: &str = "TROPS_TEST_WRITER_LOG";
const PROCESSES: u64 = 8;
const RECORDS_EACH: u64 = 100;

#[test]
fn processes_writing_at_once_never_share_a_number() {
    let dir = TempDir::new().unwrap();
    let (_, path) = new_log(&dir);

    let writers: Vec<_> = (0..PROCESSES)
        .map(|_| {
            Process::new(std::env::current_exe().unwrap())
                .args(["--exact", "writer_process", "--ignored"])
                .env(WRITER_LOG, &path)
                .spawn()
                .unwrap()
        })
        .collect();
    for mut writer in writers {
        assert!(writer.wait().unwrap().success());
    }

    let expected: Vec<u64> = (1..=1 + PROCESSES * RECORDS_EACH).collect();
    assert_eq!(numbers(&path), expected);
    assert_eq!(read(&path).unwrap().unreadable, []);
}

/// Not a test of its own: the test above runs it in separate processes.
#[test]
#[ignore = "started by processes_writing_at_once_never_share_a_number"]
fn writer_process() {
    let Some(path) = std::env::var_os(WRITER_LOG) else {
        return;
    };
    let log = SessionLog::open(path, ID.parse().unwrap());
    for number in 0..RECORDS_EACH {
        log.append(note(&format!("note {number}"))).unwrap();
    }
}
