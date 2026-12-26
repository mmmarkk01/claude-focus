//! A log of what claude-focus does and why, for when an alert doesn't come.
//! Claude Code runs the hook and shows nothing of what goes wrong in it, let
//! alone in the processes it leaves behind.
//!
//! Off unless the `debug_log` setting or `CLAUDE_FOCUS_DEBUG` turns it on. People
//! attach this log to an issue, so what Claude asks or says stays out of it.

use anyhow::{Context, Result};
use std::ffi::OsStr;
use std::fmt::Arguments;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::Config;
use crate::config_cmd::parse_bool;
use crate::dirs;

/// How big the log may be, in bytes, before a new one is started. The one before
/// it is kept, so together they can be twice as big.
const MAX_SIZE: u64 = 1 << 20;

/// `println!` for the log. Does nothing while that is off.
macro_rules! debug {
    ($($arg:tt)*) => { $crate::debug_log::write_line(format_args!($($arg)*)) };
}

pub(crate) use debug;

/// Behind `debug!`. Failing to write is ignored: logging must never get in the
/// way of an alert.
pub fn write_line(line: Arguments) {
    if let Some(mut file) = file() {
        let entry = entry(SystemTime::now(), std::process::id(), &line.to_string());
        // At once, so that lines of other processes don't end up in between.
        let _ = file.write_all(entry.as_bytes());
    }
}

/// Where a program that we don't wait for can print its errors: in the log. They
/// go nowhere while that is off.
pub fn stderr() -> Stdio {
    file()
        .and_then(|file| file.try_clone().ok())
        .map_or_else(Stdio::null, Stdio::from)
}

/// The log, opened when it's first needed. `None` while it's off.
fn file() -> Option<&'static File> {
    static FILE: OnceLock<Option<File>> = OnceLock::new();
    FILE.get_or_init(|| {
        // The unit tests would write in the log of whoever runs them.
        if cfg!(test) || !is_on(std::env::var_os("CLAUDE_FOCUS_DEBUG").as_deref(), setting) {
            return None;
        }
        open()
            .inspect_err(|e| {
                // Not `errln!`, which comes back here.
                let _ = writeln!(io::stderr(), "claude-focus: no debug log: {e:#}");
            })
            .ok()
    })
    .as_ref()
}

/// Whether the log is on. `CLAUDE_FOCUS_DEBUG`, here `variable`, goes before the
/// setting: it also works while the config file is broken. It takes the same words
/// as the setting, and anything else means on.
fn is_on(variable: Option<&OsStr>, setting: impl FnOnce() -> bool) -> bool {
    match variable {
        Some(v) if !v.is_empty() => parse_bool(&v.to_string_lossy()).unwrap_or(true),
        _ => setting(),
    }
}

/// The `debug_log` setting. Not from `Config::load`, which logs what is wrong with
/// the file and so comes back here.
fn setting() -> bool {
    Config::load_file().is_ok_and(|config| config.debug_log)
}

/// Where the log is, whether or not it's on.
pub fn path() -> Option<PathBuf> {
    Some(dirs::state()?.join("debug.log"))
}

fn open() -> Result<File> {
    let path = path().context("neither XDG_STATE_HOME nor HOME is set")?;
    path.parent()
        .map_or(Ok(()), dirs::create_private)
        .and_then(|()| open_at(&path, MAX_SIZE))
        .with_context(|| format!("can't open {}", path.display()))
}

/// Open the log at `path`. One that is bigger than `max` is first put aside as
/// `debug.log.old`, which the settings window knows by that name too.
fn open_at(path: &Path, max: u64) -> io::Result<File> {
    let open = || {
        OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(path)
    };
    let log = open()?;
    let opened = log.metadata()?;
    if opened.len() <= max {
        return Ok(log);
    }
    // Other processes may be at this too. Only the first may rename: for the next
    // one, `path` is the new log already.
    let still_there = || fs::metadata(path).is_ok_and(|now| now.ino() == opened.ino());
    if log.try_lock().is_ok() && still_there() {
        let _ = fs::rename(path, path.with_extension("log.old"));
    }
    open()
}

/// What the log says for `line` of process `pid`. Further lines are indented, so
/// that every entry starts with its time.
fn entry(time: SystemTime, pid: u32, line: &str) -> String {
    let line = line.trim_end().replace('\n', "\n    ");
    format!("{} [{pid}] {line}\n", utc(time))
}

/// `time` as `2026-06-05T21:01:47.042Z`. Local time would take a time zone crate.
fn utc(time: SystemTime) -> String {
    let since_1970 = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let seconds = since_1970.as_secs();
    let (year, month, day) = date(seconds / 86_400);
    let (hour, minute, second) = (seconds / 3600 % 24, seconds / 60 % 60, seconds % 60);
    let millis = since_1970.subsec_millis();
    format!("{year}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// The year, month and day that is `days` after 1970-01-01. This is
/// `civil_from_days` from https://howardhinnant.github.io/date_algorithms.html:
/// it counts in eras of 400 years, and starts a year in March so that a leap day
/// comes last.
fn date(days: u64) -> (u64, u64, u64) {
    let days = days + 719_468; // since 0000-03-01
    let (era, day_of_era) = (days / 146_097, days % 146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let months_since_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * months_since_march + 2) / 5 + 1;
    let month = (months_since_march + 2) % 12 + 1;
    let year = era * 400 + year_of_era + u64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }

    #[test]
    fn times_are_in_utc() {
        // From `date -u -d @<seconds> +%FT%TZ`.
        for (seconds, expected) in [
            (0, "1970-01-01T00:00:00.000Z"),
            (951_782_399, "2000-02-28T23:59:59.000Z"),
            (951_782_400, "2000-02-29T00:00:00.000Z"),
            (951_868_800, "2000-03-01T00:00:00.000Z"),
            (1_735_689_599, "2024-12-31T23:59:59.000Z"),
            (1_735_689_600, "2025-01-01T00:00:00.000Z"),
            (1_780_693_307, "2026-06-05T21:01:47.000Z"),
            (4_107_542_400, "2100-03-01T00:00:00.000Z"),
        ] {
            assert_eq!(utc(at(seconds)), expected);
        }
        let later = at(0) + Duration::from_millis(42);
        assert_eq!(utc(later), "1970-01-01T00:00:00.042Z");
    }

    #[test]
    fn every_entry_starts_with_its_time() {
        assert_eq!(entry(at(0), 7, "a"), "1970-01-01T00:00:00.000Z [7] a\n");
        assert_eq!(
            entry(at(0), 7, "a\n  b\n"),
            "1970-01-01T00:00:00.000Z [7] a\n      b\n"
        );
    }

    #[test]
    fn the_variable_goes_before_the_setting() {
        for setting in [true, false] {
            let on = |variable: Option<&str>| is_on(variable.map(OsStr::new), || setting);
            assert!(on(Some("1")));
            assert!(on(Some("true")));
            assert!(on(Some("verbose")));
            assert!(!on(Some("0")));
            assert!(!on(Some("false")));
            assert_eq!(on(Some("")), setting);
            assert_eq!(on(None), setting);
        }
    }

    #[test]
    fn a_log_that_is_too_big_is_put_aside() {
        let dir = std::env::temp_dir().join(format!("cf-debug-log-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (log, old) = (dir.join("debug.log"), dir.join("debug.log.old"));
        fs::write(&log, "12345").unwrap();
        open_at(&log, 5).unwrap();
        let kept = !old.exists();
        // All at once, as hooks can be. None may put the new log aside too.
        let lost = (0..100).find(|_| {
            fs::write(&log, "12345").unwrap();
            std::thread::scope(|s| {
                for _ in 0..8 {
                    s.spawn(|| open_at(&log, 4).unwrap());
                }
            });
            fs::read(&old).unwrap() != b"12345" || fs::read(&log).unwrap() != b""
        });
        fs::remove_dir_all(&dir).unwrap();
        assert!(kept);
        assert_eq!(lost, None);
    }
}
