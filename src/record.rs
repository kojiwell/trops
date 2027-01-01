//! One line of a log. The format is described in the book, in
//! "Log format and file layout".

use std::fmt;
use std::str::FromStr;

use jiff::Timestamp;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

/// The format version that this program writes.
pub const FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("not a valid ID: {0:?}")]
pub struct InvalidId(String);

/// The ID of a session, such as `k7m2q9x4`.
///
/// Only lowercase letters and digits are allowed, so it is safe in a file name.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SessionId(String);

impl SessionId {
    /// A new ID. Eight characters are enough to make a repeated one unlikely.
    pub fn random() -> Result<Self, getrandom::Error> {
        const CHARACTERS: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";

        let mut bytes = [0; 8];
        getrandom::fill(&mut bytes)?;
        let character = |byte: u8| char::from(CHARACTERS[usize::from(byte) % CHARACTERS.len()]);
        Ok(Self(bytes.into_iter().map(character).collect()))
    }
}

impl FromStr for SessionId {
    type Err = InvalidId;

    fn from_str(text: &str) -> Result<Self, InvalidId> {
        let valid = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
        if !text.is_empty() && text.bytes().all(valid) {
            Ok(Self(text.to_owned()))
        } else {
            Err(InvalidId(text.to_owned()))
        }
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The ID of a record: its session and its number, such as `k7m2q9x4-2`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RecordId {
    pub session: SessionId,
    pub number: u64,
}

impl FromStr for RecordId {
    type Err = InvalidId;

    fn from_str(text: &str) -> Result<Self, InvalidId> {
        let invalid = || InvalidId(text.to_owned());
        let (session, number) = text.split_once('-').ok_or_else(invalid)?;
        let id = Self {
            session: session.parse().map_err(|_| invalid())?,
            number: number.parse().map_err(|_| invalid())?,
        };
        // Refuses other spellings of the same number, such as `+2` and `02`.
        if id.number > 0 && id.to_string() == text {
            Ok(id)
        } else {
            Err(invalid())
        }
    }
}

impl fmt::Display for RecordId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.session, self.number)
    }
}

/// What a tag is added to: one record, or a whole session.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Target {
    Session(SessionId),
    Record(RecordId),
}

impl FromStr for Target {
    type Err = InvalidId;

    fn from_str(text: &str) -> Result<Self, InvalidId> {
        if text.contains('-') {
            text.parse().map(Self::Record)
        } else {
            text.parse().map(Self::Session)
        }
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Session(id) => id.fmt(f),
            Self::Record(id) => id.fmt(f),
        }
    }
}

/// IDs are plain strings in a log.
macro_rules! serde_as_string {
    ($($name:ty),+) => {$(
        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                String::deserialize(deserializer)?.parse().map_err(D::Error::custom)
            }
        }
    )+};
}

serde_as_string!(SessionId, RecordId, Target);

/// Who did the work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Actor {
    Human,
    Ai { tool: String },
}

/// The first record of every log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub host: String,
    pub workspace: Option<String>,
    pub user: String,
    /// The session that started this one.
    pub parent: Option<SessionId>,
    /// The session on the host that a login with SSH came from, if that login
    /// turned trops on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_from: Option<SessionId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    pub cwd: String,
    pub command: String,
    pub exit: i32,
    /// How long the command ran, in milliseconds. Not every AI tool says it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    /// The command that changed the file, if there was one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of: Option<RecordId>,
    /// How trops knows about it, if the line of the command does not name the
    /// file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub found: Option<HowFound>,
    /// Where the one who changed it worked, if it is known. Only without `of`,
    /// because the command says it otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    pub path: String,
    pub change: Change,
    /// Why the content is missing from `before` and `after`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped: Option<Skipped>,
    /// Empty when the file was created.
    pub before: Option<FileState>,
    /// Empty when the file was deleted.
    pub after: Option<FileState>,
}

impl FileChange {
    /// Such as `modified`, or `modified during the command`. The second one does
    /// not say that the command did it, because nobody knows that.
    pub fn what(&self) -> String {
        match &self.found {
            None => self.change.to_string(),
            Some(_) => format!("{} during the command", self.change),
        }
    }

    /// Why there is no content, if this has nothing to do with the file itself.
    pub fn content_not_wanted(&self) -> Option<&Skipped> {
        let skipped = self.skipped.as_ref();
        skipped.filter(|reason| {
            matches!(
                reason,
                Skipped::NoContent | Skipped::Binary | Skipped::Other(_)
            )
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HowFound {
    /// The file was recorded before, and was different after the command.
    During,
    /// From a newer version of trops.
    #[serde(untagged)]
    Other(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Change {
    /// The user recorded a file that was not recorded before.
    Added,
    Created,
    Modified,
    Deleted,
}

impl fmt::Display for Change {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Self::Added => "added",
            Self::Created => "created",
            Self::Modified => "modified",
            Self::Deleted => "deleted",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Skipped {
    /// On the list of secret files, or with a private key in it.
    Secret,
    /// This user was not allowed to read it.
    Unreadable,
    TooLarge,
    /// In a directory on the list of `trops no-content`.
    NoContent,
    /// A binary file, unless the settings allow it.
    Binary,
    /// From a newer version of trops.
    #[serde(untagged)]
    Other(String),
}

/// Completes a sentence that starts with "because it".
impl fmt::Display for Skipped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Secret => "is on the list of secret files or holds a private key",
            Self::Unreadable => "cannot be read by this user",
            Self::TooLarge => "is larger than 1 MB",
            Self::NoContent => "is below a directory on the list of trops no-content",
            Self::Binary => "is binary",
            Self::Other(reason) => {
                return write!(
                    f,
                    "has the reason {reason:?}, which this version of trops does not know"
                );
            }
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FileState {
    /// The Git blob ID of the content. Missing when the content was skipped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob: Option<String>,
    pub owner: String,
    pub group: String,
    /// Four octal digits, such as `0644`.
    pub mode: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Output {
    /// The command that printed the output.
    pub of: RecordId,
    pub blob: String,
    pub bytes: u64,
    /// Bytes left out of the middle, because the output was too long.
    pub omitted: u64,
    /// How many secrets were masked.
    pub masked: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub text: String,
}

/// Where a request of a person to an AI tool begins. All that follows in this
/// log belongs to it, up to the next one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// Its first line. Only kept if the settings say so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// Adds tags to something that was recorded earlier, or takes them off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tag {
    pub of: Target,
    /// Always written, because older versions cannot read a record without it.
    pub add: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove: Vec<String>,
    /// The earlier `tag` records that no longer give the removed tags. The time
    /// would not be enough, because the clocks of two hosts can differ.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cancels: Vec<RecordId>,
    /// The last record of the session that this is about. Later ones have what
    /// is set in the session. Without it, it is about all records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub through: Option<RecordId>,
}

impl Tag {
    /// Whether the tags of this record change.
    pub fn covers(&self, record: &RecordId) -> bool {
        match &self.of {
            Target::Record(id) => id == record,
            Target::Session(session) => {
                let last = self.through.as_ref();
                *session == record.session && last.is_none_or(|last| record.number <= last.number)
            }
        }
    }
}

/// The part of a record that depends on its kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Details {
    Session(Session),
    Command(Command),
    File(FileChange),
    Output(Output),
    Note(Note),
    Tag(Tag),
    Request(Request),
}

impl Details {
    fn kind(&self) -> &'static str {
        match self {
            Self::Session(_) => "session",
            Self::Command(_) => "command",
            Self::File(_) => "file",
            Self::Output(_) => "output",
            Self::Note(_) => "note",
            Self::Tag(_) => "tag",
            Self::Request(_) => "request",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub version: u32,
    pub id: RecordId,
    pub time: Timestamp,
    pub actor: Actor,
    pub tags: Vec<String>,
    pub details: Details,
}

impl Serialize for Record {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        /// Sets the order of the fields, so that logs are easy to read by eye.
        #[derive(Serialize)]
        struct Line<'a> {
            v: u32,
            id: &'a RecordId,
            time: Timestamp,
            kind: &'static str,
            actor: &'a Actor,
            tags: &'a [String],
            #[serde(flatten)]
            details: &'a Details,
        }

        Line {
            v: self.version,
            id: &self.id,
            time: self.time,
            kind: self.details.kind(),
            actor: &self.actor,
            tags: &self.tags,
            details: &self.details,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Record {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Common {
            v: u32,
            id: RecordId,
            time: Timestamp,
            kind: String,
            actor: Actor,
            tags: Vec<String>,
        }

        fn details<T: serde::de::DeserializeOwned, E: serde::de::Error>(
            line: Value,
            wrap: fn(T) -> Details,
        ) -> Result<Details, E> {
            serde_json::from_value(line).map(wrap).map_err(E::custom)
        }

        // Fields that are not known here are ignored in both steps.
        let line = Value::deserialize(deserializer)?;
        let common = Common::deserialize(&line).map_err(D::Error::custom)?;
        let details = match common.kind.as_str() {
            "session" => details(line, Details::Session),
            "command" => details(line, Details::Command),
            "file" => details(line, Details::File),
            "output" => details(line, Details::Output),
            "note" => details(line, Details::Note),
            "tag" => details(line, Details::Tag),
            "request" => details(line, Details::Request),
            other => Err(D::Error::custom(format!("unknown kind {other:?}"))),
        }?;
        Ok(Self {
            version: common.v,
            id: common.id,
            time: common.time,
            actor: common.actor,
            tags: common.tags,
            details,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_read_and_written_unchanged() {
        for text in ["k7m2q9x4", "k7m2q9x4-1", "k7m2q9x4-120"] {
            assert_eq!(text.parse::<Target>().unwrap().to_string(), text);
        }
    }

    #[test]
    fn a_session_after_a_login_with_ssh() {
        let line = r#"{"v":1,"id":"p3w8d5nh-1","time":"2026-12-24T01:02:03Z","kind":"session","actor":{"type":"human"},"tags":[],"host":"host2","workspace":null,"user":"user1","parent":null,"ssh_from":"k7m2q9x4"}"#;
        let record: Record = serde_json::from_str(line).unwrap();
        assert_eq!(serde_json::to_string(&record).unwrap(), line);

        // Other sessions look as before.
        let line = line.replace(r#","ssh_from":"k7m2q9x4""#, "");
        let record: Record = serde_json::from_str(&line).unwrap();
        assert_eq!(serde_json::to_string(&record).unwrap(), line);
    }

    #[test]
    fn malformed_ids_are_refused() {
        for text in [
            "", "-1", "a-", "a-0", "a-02", "a-+2", "a-1-2", "../a", "A", "a b",
        ] {
            assert!(text.parse::<Target>().is_err(), "{text:?}");
        }
    }
}
