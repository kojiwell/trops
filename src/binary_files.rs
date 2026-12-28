//! Decides which files are recorded without their content because they are
//! binary, such as packages and databases.
//!
//! The rule is described in the book, in "Commands".

use std::path::Path;

use globset::GlobSet;
use serde::{Deserialize, Serialize};

use crate::secret_files::{InvalidPattern, Letters, Patterns, resolve};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// Whether the rule is on.
    pub without_content: bool,
    /// Binary files to record with their content, as patterns like those of
    /// the secret files.
    pub allow: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            without_content: true,
            allow: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct BinaryFiles {
    /// Nothing if the content of all binary files is recorded.
    allowed: Option<GlobSet>,
}

impl BinaryFiles {
    pub fn new(home: &Path, settings: &Settings) -> Result<Self, InvalidPattern> {
        // Also if the rule is off, so that a mistake is not found only later.
        let mut allowed = Patterns::new(home, Letters::SameCase);
        for pattern in &settings.allow {
            allowed.add(pattern)?;
        }
        let allowed = allowed.build()?;
        Ok(Self {
            allowed: settings.without_content.then_some(allowed),
        })
    }

    /// Whether this content must not be recorded. It has to be complete.
    pub fn leaves_out(&self, path: &Path, content: &[u8]) -> bool {
        let Some(allowed) = &self.allowed else {
            return false;
        };
        if !is_binary(content) {
            return false;
        }
        let is_allowed = allowed.is_match(path)
            // The user may have named the place that a link leads to.
            || resolve(path).is_ok_and(|real| allowed.is_match(real));
        !is_allowed
    }
}

/// Only binary files have a zero byte, apart from text in UTF-16. Other old
/// encodings, such as Shift JIS, are text here.
fn is_binary(content: &[u8]) -> bool {
    content.contains(&0) && !is_utf16(content)
}

/// Whether it starts with the mark of UTF-16 and can be read as such.
fn is_utf16(content: &[u8]) -> bool {
    let (rest, unit): (_, fn([u8; 2]) -> u16) = match content {
        [0xff, 0xfe, rest @ ..] => (rest, u16::from_le_bytes),
        [0xfe, 0xff, rest @ ..] => (rest, u16::from_be_bytes),
        _ => return false,
    };
    let (pairs, odd) = rest.as_chunks::<2>();
    let units = pairs.iter().map(|pair| unit(*pair));
    // The mark of UTF-32 can start in the same way. A zero follows it.
    odd.is_empty() && char::decode_utf16(units).all(|char| char.is_ok_and(|char| char != '\0'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16(text: &str, unit: fn(u16) -> [u8; 2]) -> Vec<u8> {
        let text = format!("\u{feff}{text}");
        text.encode_utf16().flat_map(unit).collect()
    }

    #[test]
    fn a_zero_byte_makes_a_file_binary() {
        let late = [&b"a line\n".repeat(20_000)[..], b"\0"].concat();
        for binary in [b"\0".as_slice(), b"SQLite format 3\0", &late] {
            assert!(is_binary(binary));
        }
        let shift_jis = [0x93, 0xfa, 0x96, 0x7b, b'\n'];
        let texts = [b"".as_slice(), "日本\n".as_bytes(), &shift_jis, b"\x1b[31m"];
        for text in texts {
            assert!(!is_binary(text), "{text:?}");
        }
    }

    #[test]
    fn text_in_utf_16_is_not_binary() {
        for unit in [u16::to_le_bytes, u16::to_be_bytes] {
            // The last one needs two units.
            let text = utf16("name = 日本 \u{1f600}\r\n", unit);
            assert!(text.contains(&0));
            assert!(!is_binary(&text));

            // Without the mark.
            assert!(is_binary(&text[2..]));
            // Cut in the middle of a unit.
            assert!(is_binary(&text[..text.len() - 1]));
            // Half of a character that needs two units.
            let half = [text.as_slice(), &unit(0xd83d)].concat();
            assert!(is_binary(&half));
            assert!(is_binary(&utf16("a\0", unit)));
        }
        // UTF-32
        assert!(is_binary(b"\xff\xfe\0\0a\0\0\0"));
    }

    #[test]
    fn allowed_files_and_the_switch() {
        let home = Path::new("/home/user1");
        let settings = |without_content, allow: &[&str]| Settings {
            without_content,
            allow: allow.iter().map(|&pattern| pattern.into()).collect(),
        };
        let leaves_out = |settings: &Settings, path: &str| {
            let rule = BinaryFiles::new(home, settings).unwrap();
            rule.leaves_out(Path::new(path), b"\0")
        };
        assert!(leaves_out(&Settings::default(), "/srv/a.mo"));
        assert!(!leaves_out(&settings(false, &[]), "/srv/a.mo"));

        let some = settings(true, &["*.mo", "/srv/data/", "~/small.db"]);
        for path in ["/srv/a.mo", "/srv/data/x/y", "/home/user1/small.db"] {
            assert!(!leaves_out(&some, path), "{path}");
        }
        for path in ["/srv/a.MO", "/srv/other", "/home/user2/small.db"] {
            assert!(leaves_out(&some, path), "{path}");
        }
        for without_content in [true, false] {
            let wrong = settings(without_content, &["data/a.mo"]);
            assert!(BinaryFiles::new(home, &wrong).is_err());
        }
    }
}
