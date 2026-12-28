//! What a login with SSH passes on to trops on the other host, in `LC_TROPS`.
//!
//! The shell setup writes it, see `src/shell/common.sh`: the ID of the session,
//! a colon, and the tags as they are in the file of `TropsDir::tags`. An
//! example is `k7m2q9x4:["app#12"]`.

use std::str::FromStr;

use crate::record::SessionId;
use crate::tags::TagName;

pub const VARIABLE: &str = "LC_TROPS";

/// More than anyone needs, and little enough for a log and a screen.
const MAX_BYTES: usize = 4096;
const MAX_ID_BYTES: usize = 64;

/// Does not show the value, because it can come from anyone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the value of LC_TROPS is not one that trops writes")]
pub struct InvalidPassedOn;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PassedOn {
    /// The session on the host that the login came from.
    pub session: SessionId,
    pub tags: Vec<TagName>,
}

impl FromStr for PassedOn {
    type Err = InvalidPassedOn;

    fn from_str(text: &str) -> Result<Self, InvalidPassedOn> {
        if text.len() > MAX_BYTES {
            return Err(InvalidPassedOn);
        }
        let (session, tags) = text.split_once(':').ok_or(InvalidPassedOn)?;
        if session.len() > MAX_ID_BYTES {
            return Err(InvalidPassedOn);
        }
        let tags: Vec<String> = serde_json::from_str(tags).map_err(|_| InvalidPassedOn)?;
        let tag = |tag: String| match tag.contains(changes_direction) {
            true => Err(InvalidPassedOn),
            false => tag.parse().map_err(|_| InvalidPassedOn),
        };
        Ok(Self {
            session: session.parse().map_err(|_| InvalidPassedOn)?,
            tags: tags.into_iter().map(tag).collect::<Result<_, _>>()?,
        })
    }
}

/// These invisible characters make a terminal show a text in another order.
/// Control characters are not allowed in any tag.
pub(crate) fn changes_direction(c: char) -> bool {
    matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_and_its_tags() {
        let passed_on: PassedOn = r#"k7m2q9x4:["app#12","a:\"b\\"]"#.parse().unwrap();
        assert_eq!(passed_on.session.to_string(), "k7m2q9x4");
        let tags: Vec<String> = passed_on.tags.into_iter().map(String::from).collect();
        assert_eq!(tags, ["app#12", r#"a:"b\"#]);

        let passed_on: PassedOn = "k7m2q9x4:[]".parse().unwrap();
        assert_eq!(passed_on.tags, []);
    }

    #[test]
    fn anything_else_is_refused() {
        let long_tag = format!("k7m2q9x4:[\"{}\"]", "a".repeat(MAX_BYTES));
        let long_id = format!("{}:[]", "a".repeat(MAX_ID_BYTES + 1));
        for text in [
            "",
            "en_US.UTF-8",
            "k7m2q9x4",
            "k7m2q9x4:",
            "k7m2q9x4:app#12",
            "../../x:[]",
            "K7M2:[]",
            ":[]",
            "k7m2q9x4:[] ; id",
            "k7m2q9x4:{}",
            "k7m2q9x4:[1]",
            "k7m2q9x4:[\"\"]",
            "k7m2q9x4:[\"a b\"]",
            "k7m2q9x4:[\"a,b\"]",
            "k7m2q9x4:[\"a\x1b[2J\"]",
            r#"k7m2q9x4:["a\u001b[2J"]"#,
            r#"k7m2q9x4:["a\nb"]"#,
            r#"k7m2q9x4:["a\u009bb"]"#,
            r#"k7m2q9x4:["a\u202eb"]"#,
            &long_tag,
            &long_id,
        ] {
            assert_eq!(text.parse::<PassedOn>(), Err(InvalidPassedOn), "{text:?}");
        }
    }
}
