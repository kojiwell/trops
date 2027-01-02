//! A point in time as a person would type it.

use std::str::FromStr;

use jiff::civil::{Date, DateTime, Time};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "not a time: {0:?}. Use for example 30m, 2h, 3d, 1w, 10:00, 2026-12-24 or '2026-12-24 10:00'"
)]
pub struct InvalidTime(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    Ago(SignedDuration),
    /// Today, in local time.
    At(Time),
    On(DateTime),
    /// The whole day.
    Day(Date),
}

impl FromStr for When {
    type Err = InvalidTime;

    fn from_str(text: &str) -> Result<Self, InvalidTime> {
        let invalid = || InvalidTime(text.to_owned());
        let hours = |unit| match unit {
            "h" => Some(1),
            "d" => Some(24),
            "w" => Some(24 * 7),
            _ => None,
        };
        let digits = text.bytes().take_while(u8::is_ascii_digit).count();
        let (number, unit) = text.split_at(digits);
        if let Ok(number) = number.parse::<u32>() {
            if unit == "m" {
                return Ok(Self::Ago(SignedDuration::from_mins(number.into())));
            }
            if let Some(hours) = hours(unit) {
                return Ok(Self::Ago(SignedDuration::from_hours(
                    i64::from(number) * hours,
                )));
            }
        }
        for format in ["%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M"] {
            if let Ok(time) = DateTime::strptime(format, text) {
                return Ok(Self::On(time));
            }
        }
        if let Ok(date) = Date::strptime("%Y-%m-%d", text) {
            return Ok(Self::Day(date));
        }
        let time = Time::strptime("%H:%M", text).map_err(|_| invalid())?;
        Ok(Self::At(time))
    }
}

impl When {
    /// Where a time begins that is given like this.
    pub fn start(self, now: Timestamp, zone: &TimeZone) -> Result<Timestamp, jiff::Error> {
        let local = |time: DateTime| Ok(zone.to_zoned_datetime(time)?.timestamp());
        match self {
            Self::Ago(duration) => now.checked_sub(duration),
            Self::At(time) => local(zone.to_datetime(now).date().to_datetime(time)),
            Self::On(time) => local(time),
            Self::Day(date) => local(date.to_datetime(Time::midnight())),
        }
    }

    /// Where it ends. A day alone is meant with all of its work.
    pub fn end(self, now: Timestamp, zone: &TimeZone) -> Result<Timestamp, jiff::Error> {
        match self {
            Self::Day(date) => Self::Day(date.tomorrow()?).start(now, zone),
            _ => self.start(now, zone),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_understood() {
        let now: Timestamp = "2026-12-24T03:00:30Z".parse().unwrap();
        let zone = TimeZone::fixed(jiff::tz::offset(9));
        for (text, expected) in [
            ("30m", "2026-12-24T02:30:30Z"),
            ("2h", "2026-12-24T01:00:30Z"),
            ("3d", "2026-12-21T03:00:30Z"),
            ("1w", "2026-12-17T03:00:30Z"),
            ("10:00", "2026-12-24T01:00:00Z"),
            ("2026-12-24", "2026-12-23T15:00:00Z"),
            ("2026-12-01 09:30", "2026-12-01T00:30:00Z"),
            ("2026-12-01T09:30", "2026-12-01T00:30:00Z"),
        ] {
            let when: When = text.parse().unwrap();
            let start = when.start(now, &zone).unwrap();
            assert_eq!(start.to_string(), expected, "{text}");
            let end = when.end(now, &zone).unwrap();
            let is_day = text == "2026-12-24";
            let length = SignedDuration::from_hours(if is_day { 24 } else { 0 });
            assert_eq!(end.duration_since(start), length, "{text}");
        }
        for text in ["", "2", "h", "2x", "25:00", "2026-13-01", "-2h", "日"] {
            assert!(text.parse::<When>().is_err(), "{text}");
        }
    }
}
