//! Several records or sessions at once, as a person would type them.

use std::fmt;
use std::str::FromStr;

use crate::record::{InvalidId, RecordId, SessionId, Target};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InvalidTargets {
    #[error(transparent)]
    Id(#[from] InvalidId),
    #[error(
        "not a valid range: {0:?}. Use for example 'k7m2q9x4-[3-8]' or 'k7m2q9x4-[3,5-8]', in quotes"
    )]
    Range(String),
    #[error("{0} ends before it begins")]
    Backwards(Range),
}

/// The records of one session from one number to another, with both of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Range {
    pub session: SessionId,
    pub first: u64,
    pub last: u64,
}

impl Range {
    pub fn ends(&self) -> [RecordId; 2] {
        [self.first, self.last].map(|number| RecordId {
            session: self.session.clone(),
            number,
        })
    }

    pub fn contains(&self, id: &RecordId) -> bool {
        id.session == self.session && (self.first..=self.last).contains(&id.number)
    }
}

impl fmt::Display for Range {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-[{}-{}]", self.session, self.first, self.last)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    One(Target),
    Range(Range),
}

/// Such as `k7m2q9x4`, `k7m2q9x4-3`, `k7m2q9x4-[3,5-8]`, or several of them with
/// commas in between.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Targets(pub Vec<Part>);

impl FromStr for Targets {
    type Err = InvalidTargets;

    fn from_str(text: &str) -> Result<Self, InvalidTargets> {
        let mut parts = Vec::new();
        let mut rest = text;
        loop {
            // A comma in brackets does not end the part.
            let end = match (rest.find(','), rest.find('[')) {
                (Some(comma), Some(open)) if open < comma => match rest[open..].find(']') {
                    Some(close) => open + close + 1,
                    None => return Err(InvalidTargets::Range(rest.to_owned())),
                },
                (Some(comma), _) => comma,
                (None, _) => rest.len(),
            };
            let (part, after) = rest.split_at(end);
            add_part(&mut parts, part)?;
            if after.is_empty() {
                return Ok(Self(parts));
            }
            rest = after
                .strip_prefix(',')
                .ok_or_else(|| InvalidTargets::Range(text.to_owned()))?;
        }
    }
}

fn add_part(parts: &mut Vec<Part>, text: &str) -> Result<(), InvalidTargets> {
    let Some((session, numbers)) = text.split_once("-[") else {
        // Otherwise `k7m2q9x4-3-8` would only be called a wrong ID.
        let is_range = text.contains(['[', ']']) || text.matches('-').count() > 1;
        if is_range {
            return Err(InvalidTargets::Range(text.to_owned()));
        }
        parts.push(Part::One(text.parse()?));
        return Ok(());
    };
    let invalid = || InvalidTargets::Range(text.to_owned());
    let session: SessionId = session.parse().map_err(|_| invalid())?;
    let numbers = numbers.strip_suffix(']').ok_or_else(invalid)?;
    let record = |number: &str| -> Result<RecordId, InvalidTargets> {
        format!("{session}-{number}").parse().map_err(|_| invalid())
    };
    for number in numbers.split(',') {
        let Some((first, last)) = number.split_once('-') else {
            parts.push(Part::One(Target::Record(record(number)?)));
            continue;
        };
        let range = Range {
            session: session.clone(),
            first: record(first)?.number,
            last: record(last)?.number,
        };
        if range.last < range.first {
            return Err(InvalidTargets::Backwards(range));
        }
        parts.push(Part::Range(range));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The parts in their shortest form.
    fn parts(text: &str) -> Vec<String> {
        let Targets(parts) = text.parse().unwrap();
        let shown = |part: &Part| match part {
            Part::One(target) => target.to_string(),
            Part::Range(range) => range.to_string(),
        };
        parts.iter().map(shown).collect()
    }

    #[test]
    fn several_targets_are_understood() {
        for (text, expected) in [
            ("aaaa", &["aaaa"] as &[&str]),
            ("aaaa-3", &["aaaa-3"]),
            ("aaaa-[3-8]", &["aaaa-[3-8]"]),
            ("aaaa-[3-3]", &["aaaa-[3-3]"]),
            ("aaaa-[3]", &["aaaa-3"]),
            ("aaaa-[3,5-8]", &["aaaa-3", "aaaa-[5-8]"]),
            (
                "aaaa-3,bbbb-[1-5,7],cccc",
                &["aaaa-3", "bbbb-[1-5]", "bbbb-7", "cccc"],
            ),
        ] {
            assert_eq!(parts(text), expected, "{text}");
        }
    }

    #[test]
    fn wrong_targets_are_refused() {
        for text in [
            "",
            "aaaa,",
            ",aaaa",
            "aaaa-",
            "aaaa-0",
            "aaaa-3-8",
            "aaaa-[3-8",
            "aaaa-3-8]",
            "aaaa-[]",
            "aaaa-[3-]",
            "aaaa-[-8]",
            "aaaa-[3,]",
            "aaaa-[0-8]",
            "aaaa-[03-8]",
            "aaaa-[3-8]x",
            "aaaa-[3-8]bbbb,cccc",
            "aaaa-[3,8]bbbb",
            "aaaa[3-8]",
            "-[3-8]",
            "aaaa-[3 - 8]",
            "aaaa-[3-99999999999999999999999]",
        ] {
            assert!(text.parse::<Targets>().is_err(), "{text}");
        }
        let error = "aaaa-[8-3]".parse::<Targets>().unwrap_err();
        assert_eq!(error.to_string(), "aaaa-[8-3] ends before it begins");
    }
}
