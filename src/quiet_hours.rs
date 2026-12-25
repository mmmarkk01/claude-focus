//! The `quiet_hours` setting: a daily window without banner and sound.

use anyhow::{anyhow, Error};
use std::str::FromStr;

/// `"HH:MM-HH:MM"`, as minutes since midnight. The end isn't part of it, and it
/// can go past midnight (`22:00-08:00`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuietHours {
    start: u32,
    end: u32,
}

impl QuietHours {
    /// Whether `minute` (since midnight) is in the window.
    pub fn contains(self, minute: u32) -> bool {
        if self.start <= self.end {
            (self.start..self.end).contains(&minute)
        } else {
            minute >= self.start || minute < self.end
        }
    }
}

impl FromStr for QuietHours {
    type Err = Error;

    fn from_str(window: &str) -> Result<Self, Error> {
        window
            .split_once('-')
            .and_then(|(start, end)| {
                Some(Self {
                    start: parse_time(start)?,
                    end: parse_time(end)?,
                })
            })
            .ok_or_else(|| anyhow!("{window:?} isn't \"HH:MM-HH:MM\""))
    }
}

/// `HH:MM` as minutes since midnight. A single digit is fine too, so a window
/// like `9:00-17:00` that someone wrote in the file by hand keeps working.
pub fn parse_time(time: &str) -> Option<u32> {
    // `parse` alone would also take a sign.
    let number = |s: &str| {
        let digits = matches!(s.len(), 1 | 2) && s.bytes().all(|b| b.is_ascii_digit());
        digits.then(|| s.parse::<u32>().ok()).flatten()
    };
    let (hour, minute) = time.trim().split_once(':')?;
    let (hour, minute) = (number(hour)?, number(minute)?);
    (hour < 24 && minute < 60).then_some(hour * 60 + minute)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(s: &str) -> QuietHours {
        s.parse().unwrap()
    }

    #[test]
    fn times_are_minutes_since_midnight() {
        assert_eq!(parse_time("00:00"), Some(0));
        assert_eq!(parse_time("09:30"), Some(570));
        assert_eq!(parse_time("9:05"), Some(545));
        assert_eq!(parse_time("23:59"), Some(1439));
        for bad in [
            "24:00", "12:60", "bad", "12", "", ":", "+9:05", "9:+5", "-1:00", "009:00", "٩:00",
        ] {
            assert_eq!(parse_time(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_window_within_a_day_excludes_its_end() {
        let w = window("09:00-17:00");
        assert!(!w.contains(539));
        assert!(w.contains(540));
        assert!(w.contains(1019));
        assert!(!w.contains(1020));
    }

    #[test]
    fn a_window_can_go_past_midnight() {
        let w = window("22:00-08:00");
        assert!(w.contains(1320)); // 22:00
        assert!(w.contains(0));
        assert!(w.contains(479)); // 07:59
        assert!(!w.contains(480)); // 08:00
        assert!(!w.contains(720));
    }

    #[test]
    fn a_window_of_no_length_is_never_quiet() {
        assert!(!window("09:00-09:00").contains(540));
    }

    #[test]
    fn anything_else_is_not_a_window() {
        for bad in [
            "",
            "nonsense",
            "22:00",
            "25:00-26:00",
            "+9:5-+1:1",
            "22:00–08:00",
        ] {
            assert!(bad.parse::<QuietHours>().is_err(), "{bad}");
        }
    }
}
