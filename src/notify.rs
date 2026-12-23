use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::config::Config;
use crate::subprocess::{kill, output_by};

/// notify-send urgency. `critical` cuts through and persists (GNOME ignores the
/// expire-time for it), used for permission prompts; everything else is `normal`.
fn urgency_for(notification_type: &str) -> &'static str {
    match notification_type {
        "permission_prompt" => "critical",
        _ => "normal",
    }
}

/// Final path component of `cwd` (the project dir), or None when empty / root.
pub(crate) fn project_basename(cwd: &str) -> Option<String> {
    std::path::Path::new(cwd)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
}

/// Append the project name to the title so concurrent sessions are
/// distinguishable, e.g. "Claude Code — Permission Required · claude-focus".
/// A None / empty / root cwd yields the base title unchanged.
fn title_with_project(base: &str, cwd: Option<&str>) -> String {
    match cwd.and_then(project_basename) {
        Some(name) => format!("{base} · {name}"),
        None => base.to_string(),
    }
}

/// Parse "HH:MM" into minutes-since-midnight (0..=1439). None if malformed.
fn parse_hm(s: &str) -> Option<u32> {
    let (h, m) = s.trim().split_once(':')?;
    let h: u32 = h.parse().ok()?;
    let m: u32 = m.parse().ok()?;
    if h < 24 && m < 60 {
        Some(h * 60 + m)
    } else {
        None
    }
}

/// Whether `window` is a well-formed `"HH:MM-HH:MM"` quiet-hours value. Used
/// by `config set` to reject a typo up front instead of silently storing a
/// window `in_quiet_hours` would treat as "never quiet".
pub(crate) fn valid_quiet_hours(window: &str) -> bool {
    window
        .split_once('-')
        .map(|(a, b)| parse_hm(a).is_some() && parse_hm(b).is_some())
        .unwrap_or(false)
}

/// True if `now_min` (minutes since midnight) is inside the quiet window
/// `"HH:MM-HH:MM"`. Supports windows that wrap past midnight (e.g.
/// "22:00-08:00"). End is exclusive. A malformed/None window is "no quiet
/// hours" (false) — never silently swallow a bad value into "always quiet".
fn in_quiet_hours(window: Option<&str>, now_min: u32) -> bool {
    let Some(window) = window else {
        return false;
    };
    let Some((start, end)) = window.split_once('-') else {
        return false;
    };
    let (Some(start), Some(end)) = (parse_hm(start), parse_hm(end)) else {
        return false;
    };
    if start <= end {
        now_min >= start && now_min < end
    } else {
        now_min >= start || now_min < end
    }
}

/// How long gsettings may take, counted from its start, before we kill it and
/// notify as usual.
const DND_LIMIT: Duration = Duration::from_secs(1);

/// A running check of GNOME's Do Not Disturb, so the caller can do other work
/// before it needs the answer. Dropping it stops the check.
pub struct DndCheck {
    /// `None` when gsettings couldn't be started.
    child: Option<Child>,
    deadline: Instant,
}

impl DndCheck {
    pub fn start() -> Self {
        let child = Command::new("gsettings")
            .args(["get", "org.gnome.desktop.notifications", "show-banners"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        Self {
            child: child.ok(),
            deadline: Instant::now() + DND_LIMIT,
        }
    }

    /// GNOME "show banners" == false ⇒ Do Not Disturb on. Waits for the answer,
    /// at most until the deadline. Best-effort: any failure (no gsettings,
    /// non-GNOME, parse miss, no answer in time) ⇒ false, i.e. notify normally.
    /// Never false-suppress.
    fn active(mut self) -> bool {
        self.child
            .take()
            .and_then(|child| output_by(child, self.deadline))
            .is_some_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "false")
    }
}

impl Drop for DndCheck {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            kill(child);
        }
    }
}

/// Local wall-clock minutes-since-midnight via `date` (a standard tool — avoids
/// pulling in a timezone crate, consistent with the zero-runtime-deps ethos).
fn now_minutes() -> Option<u32> {
    let out = Command::new("date").arg("+%H:%M").output().ok()?;
    parse_hm(String::from_utf8_lossy(&out.stdout).trim())
}

/// Whether the *noisy* legs (banner + sound) should be suppressed right now:
/// GNOME DND on, OR inside the configured quiet-hours window. Focus is NOT
/// gated by this. `date` is only spawned when a quiet-hours window is actually
/// configured (the common case is unset → no extra subprocess on the hot path).
fn notifications_silenced(dnd: DndCheck, config: &Config) -> bool {
    if dnd.active() {
        return true;
    }
    match config.quiet_hours.as_deref() {
        Some(window) => now_minutes()
            .map(|now| in_quiet_hours(Some(window), now))
            .unwrap_or(false),
        None => false,
    }
}

/// notify-send argv. The `--` keeps a title or message that starts with a dash
/// from being read as an option: notify-send would then fail, or hang on
/// `--wait`.
fn banner_args<'a>(
    urgency: &'a str,
    timeout_ms: &'a str,
    title: &'a str,
    body: &'a str,
) -> [&'a str; 9] {
    [
        "--urgency",
        urgency,
        "--expire-time",
        timeout_ms,
        "--app-name",
        "Claude Code",
        "--",
        title,
        body,
    ]
}

/// Show the banner and play the sound, unless DND (as `dnd` finds) or quiet
/// hours silence them. `dnd` is `None` for `test`, which always alerts.
pub fn send_notification(
    notification_type: &str,
    message: &str,
    cwd: Option<&str>,
    config: &Config,
    dnd: Option<DndCheck>,
) {
    // Auto-focus is unaffected (it lives in main::dispatch).
    if dnd.is_some_and(|d| notifications_silenced(d, config)) {
        return;
    }

    let base_title = match notification_type {
        "permission_prompt" => "Claude Code — Permission Required",
        "idle_prompt" => "Claude Code — Ready for Input",
        "elicitation_dialog" => "Claude Code — Question",
        "auth_success" => "Claude Code — Authenticated",
        _ => "Claude Code",
    };
    let title = title_with_project(base_title, cwd);

    let body = if message.is_empty() {
        match notification_type {
            "permission_prompt" => "Claude Code needs your permission to continue.",
            "idle_prompt" => "Claude Code is waiting for your input.",
            "elicitation_dialog" => "Claude Code has a question for you.",
            "auth_success" => "Authentication successful.",
            _ => "Claude Code needs attention.",
        }
    } else {
        message
    };

    let timeout_ms = config.notification_timeout_ms.to_string();

    let urgency = urgency_for(notification_type);

    let _ = Command::new("notify-send")
        .args(banner_args(urgency, &timeout_ms, &title, body))
        .process_group(0)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();

    if config.play_sound {
        if let Some(ref sound_file) = config.sound_file {
            play_sound(sound_file);
        }
    }
}

/// Sound players to try, in order, as (program, leading args). Keep in sync
/// with scripts/install.sh (preflight) and extension/prefs.js (sound preview). The sound file is
/// appended as the final argument. PipeWire first (the common modern default),
/// then PulseAudio, then libcanberra, then ffmpeg as a last resort.
pub(crate) const SOUND_PLAYERS: [(&str, &[&str]); 4] = [
    ("pw-play", &[]),
    ("paplay", &[]),
    ("canberra-gtk-play", &["-f"]),
    ("ffplay", &["-nodisp", "-autoexit", "-loglevel", "quiet"]),
];

/// Fire-and-forget the first player in `SOUND_PLAYERS` that spawns.
fn play_sound(sound_file: &str) {
    play_with_first_available(sound_file, |prog, args| {
        Command::new(prog)
            .args(args)
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| ())
    });
}

/// Try each player in order until `spawn` succeeds; return the one that did.
/// A spawn error (typically NotFound: player not installed) moves on to the next
/// candidate. Spawning does not wait for playback, so this stays fast. The
/// spawner is injected so the fallback order is testable without real binaries.
fn play_with_first_available<F>(sound_file: &str, mut spawn: F) -> Option<&'static str>
where
    F: FnMut(&str, &[&str]) -> std::io::Result<()>,
{
    SOUND_PLAYERS.iter().find_map(|(prog, lead)| {
        let mut args: Vec<&str> = lead.to_vec();
        args.push(sound_file);
        spawn(prog, &args).ok().map(|_| *prog)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_is_critical() {
        assert_eq!(urgency_for("permission_prompt"), "critical");
    }

    #[test]
    fn other_types_are_normal() {
        assert_eq!(urgency_for("idle_prompt"), "normal");
        assert_eq!(urgency_for("elicitation_dialog"), "normal");
        assert_eq!(urgency_for(""), "normal");
    }

    #[test]
    fn title_and_message_come_after_the_end_of_options() {
        let args = banner_args("normal", "5000", "Claude Code", "--wait");
        assert_eq!(args[args.len() - 3..], ["--", "Claude Code", "--wait"]);
    }

    #[test]
    fn title_includes_project_basename() {
        assert_eq!(
            title_with_project(
                "Claude Code — Permission Required",
                Some("/home/u/git_repos/claude-focus")
            ),
            "Claude Code — Permission Required · claude-focus"
        );
    }

    #[test]
    fn title_unchanged_without_cwd() {
        assert_eq!(title_with_project("Claude Code", None), "Claude Code");
        assert_eq!(title_with_project("Claude Code", Some("")), "Claude Code");
        assert_eq!(title_with_project("Claude Code", Some("/")), "Claude Code");
    }

    #[test]
    fn parse_hm_basic() {
        assert_eq!(parse_hm("00:00"), Some(0));
        assert_eq!(parse_hm("09:30"), Some(570));
        assert_eq!(parse_hm("23:59"), Some(1439));
        assert_eq!(parse_hm("24:00"), None);
        assert_eq!(parse_hm("12:60"), None);
        assert_eq!(parse_hm("bad"), None);
        assert_eq!(parse_hm("12"), None);
    }

    #[test]
    fn quiet_hours_none_is_never_quiet() {
        assert!(!in_quiet_hours(None, 0));
        assert!(!in_quiet_hours(None, 720));
    }

    #[test]
    fn quiet_hours_simple_window() {
        // 09:00-17:00 -> minutes 540..1020 (end exclusive)
        assert!(!in_quiet_hours(Some("09:00-17:00"), 539));
        assert!(in_quiet_hours(Some("09:00-17:00"), 540));
        assert!(in_quiet_hours(Some("09:00-17:00"), 1019));
        assert!(!in_quiet_hours(Some("09:00-17:00"), 1020));
    }

    #[test]
    fn quiet_hours_wraps_midnight() {
        // 22:00-08:00 -> >=1320 OR <480
        assert!(in_quiet_hours(Some("22:00-08:00"), 1320)); // 22:00
        assert!(in_quiet_hours(Some("22:00-08:00"), 0)); // 00:00
        assert!(in_quiet_hours(Some("22:00-08:00"), 479)); // 07:59
        assert!(!in_quiet_hours(Some("22:00-08:00"), 480)); // 08:00
        assert!(!in_quiet_hours(Some("22:00-08:00"), 720)); // noon
    }

    #[test]
    fn malformed_quiet_hours_is_not_quiet() {
        assert!(!in_quiet_hours(Some("nonsense"), 720));
        assert!(!in_quiet_hours(Some("25:00-26:00"), 720));
        assert!(!in_quiet_hours(Some("22:00"), 720)); // no dash
    }

    use std::io::{Error, ErrorKind};

    #[test]
    fn sound_uses_first_player_when_available() {
        let mut tried = Vec::new();
        let used = play_with_first_available("/s.oga", |p, a| {
            tried.push((p.to_string(), a.join(" ")));
            Ok(())
        });
        assert_eq!(used, Some("pw-play"));
        assert_eq!(tried, vec![("pw-play".to_string(), "/s.oga".to_string())]);
    }

    #[test]
    fn sound_falls_back_in_order_until_one_spawns() {
        let mut tried = Vec::new();
        let used = play_with_first_available("/s.oga", |p, a| {
            tried.push(p.to_string());
            if p == "canberra-gtk-play" {
                assert_eq!(a, ["-f", "/s.oga"]);
                Ok(())
            } else {
                Err(Error::from(ErrorKind::NotFound))
            }
        });
        assert_eq!(used, Some("canberra-gtk-play"));
        assert_eq!(tried, ["pw-play", "paplay", "canberra-gtk-play"]);
    }

    #[test]
    fn sound_ffplay_is_last_resort_and_gets_no_window_flags() {
        let used = play_with_first_available("/s.oga", |p, a| {
            if p == "ffplay" {
                assert_eq!(a.last(), Some(&"/s.oga"));
                assert!(a.contains(&"-nodisp") && a.contains(&"-autoexit"));
                Ok(())
            } else {
                Err(Error::from(ErrorKind::NotFound))
            }
        });
        assert_eq!(used, Some("ffplay"));
    }

    #[test]
    fn sound_none_available_tries_all_and_returns_none() {
        let mut n = 0;
        let used = play_with_first_available("/s.oga", |_, _| {
            n += 1;
            Err(Error::from(ErrorKind::NotFound))
        });
        assert_eq!(used, None);
        assert_eq!(n, SOUND_PLAYERS.len());
    }
}
