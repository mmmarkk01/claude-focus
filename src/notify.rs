use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use crate::config::Config;
use crate::debug_log::{self, debug};
use crate::notification::{NotificationType, Urgency};
use crate::output::outln;
use crate::quiet_hours::parse_time;
use crate::subprocess::{kill, output_by, output_within, start_detached};
use crate::text::project_name;

/// Append the project name to the title so concurrent sessions are
/// distinguishable, e.g. "Claude Code — Permission Required · claude-focus".
/// A None / empty / root cwd yields the base title unchanged.
fn title_with_project(base: &str, cwd: Option<&str>) -> String {
    match cwd.and_then(project_name) {
        Some(name) => format!("{base} · {name}"),
        None => base.to_string(),
    }
}

/// How long gsettings may take, counted from its start, before we kill it and
/// notify as usual.
const DND_LIMIT: Duration = Duration::from_secs(1);

/// A running check of GNOME's Do Not Disturb, so the caller can do other work
/// before it needs the answer. Dropping it stops the check.
pub struct DndCheck {
    /// `None` when gsettings couldn't be started, or needn't be.
    child: Option<Child>,
    deadline: Instant,
}

impl DndCheck {
    pub fn start() -> Self {
        let child = Command::new("gsettings")
            .args(["get", "org.gnome.desktop.notifications", "show-banners"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(debug_log::stderr())
            .spawn()
            .inspect_err(|e| debug!("can't start gsettings: {e}"));
        Self {
            child: child.ok(),
            deadline: Instant::now() + DND_LIMIT,
        }
    }

    /// The check for an alert that Do Not Disturb doesn't stop.
    pub fn skipped() -> Self {
        Self {
            child: None,
            deadline: Instant::now(),
        }
    }

    /// GNOME "show banners" == false ⇒ Do Not Disturb on. Waits for the answer,
    /// at most until the deadline. Best-effort: any failure (no gsettings,
    /// non-GNOME, parse miss, no answer in time) ⇒ false, i.e. notify normally.
    /// Never false-suppress.
    fn active(mut self) -> bool {
        let Some(child) = self.child.take() else {
            return false;
        };
        let Some(answer) = output_by(child, self.deadline) else {
            debug!("gsettings: no answer within {DND_LIMIT:?}");
            return false;
        };
        let show_banners = String::from_utf8_lossy(&answer.stdout);
        debug!("gsettings: show-banners is {:?}", show_banners.trim());
        show_banners.trim() == "false"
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
/// pulling in a timezone crate).
fn now_minutes() -> Option<u32> {
    let out = output_within(Command::new("date").arg("+%H:%M"), Duration::from_secs(1)).ok()?;
    parse_time(&String::from_utf8_lossy(&out.stdout))
}

/// Whether the *noisy* legs (banner + sound) should be suppressed right now:
/// GNOME DND on, OR inside the configured quiet-hours window. Focus is NOT
/// gated by this. `date` is only spawned when a quiet-hours window is actually
/// configured (the common case is unset → no extra subprocess on the hot path).
fn notifications_silenced(dnd: DndCheck, config: &Config) -> bool {
    dnd.active()
        || config
            .quiet_window()
            .is_some_and(|window| now_minutes().is_some_and(|now| window.contains(now)))
}

/// Below the message while the config file can't be used. The user has to learn
/// it here, because Claude Code doesn't show what the hook prints.
const SETTINGS_IGNORED: &str =
    "Your settings are ignored: claude-focus can't use config.toml. To see why: claude-focus doctor";

/// The arguments that make notify-send show the banner. The `--` keeps a title or
/// message that starts with a dash from being read as an option: notify-send
/// would then fail, or hang on `--wait`.
fn banner_args(
    notification_type: &NotificationType,
    message: &str,
    cwd: Option<&str>,
    config: &Config,
) -> [String; 9] {
    let mut body = if message.is_empty() {
        notification_type.banner().message
    } else {
        message
    }
    .to_string();
    if config.file_ignored {
        body = format!("{body}\n{SETTINGS_IGNORED}");
    }
    [
        "--urgency".into(),
        config.urgency_for(notification_type).name().into(),
        "--expire-time".into(),
        config.notification_timeout_ms.to_string(),
        "--app-name".into(),
        "Claude Code".into(),
        "--".into(),
        title_with_project(config.title_for(notification_type), cwd),
        body,
    ]
}

/// Show the banner and play the sound (if `may_ring`), unless DND (as `dnd`
/// finds) or quiet hours silence them. `dnd` is `None` for `test`, which always
/// alerts. Returns whether a banner is shown, as far as we can tell.
pub fn send_notification(
    notification_type: &NotificationType,
    message: &str,
    cwd: Option<&str>,
    config: &Config,
    dnd: Option<DndCheck>,
    may_ring: bool,
) -> bool {
    // Auto-focus is unaffected (it lives in main::dispatch).
    if dnd.is_some_and(|d| notifications_silenced(d, config)) {
        debug!("no banner or sound: Do Not Disturb or quiet hours");
        return false;
    }

    let args = banner_args(notification_type, message, cwd, config);
    let sent = start_detached(Command::new("notify-send").args(args)).is_ok();

    if may_ring {
        if let Some(sound_file) = config.sound_for(notification_type) {
            play_sound(sound_file);
        }
    }
    sent && config.urgency_for(notification_type) != Urgency::Low
}

/// Sound players to try, in order, as (program, leading args). The sound file is
/// appended as the final argument. PipeWire first (the common modern default),
/// then PulseAudio, then libcanberra, then ffmpeg as a last resort.
pub(crate) const SOUND_PLAYERS: [(&str, &[&str]); 4] = [
    ("pw-play", &[]),
    ("paplay", &[]),
    ("canberra-gtk-play", &["-f"]),
    ("ffplay", &["-nodisp", "-autoexit", "-loglevel", "quiet"]),
];

/// `play-sound`, the preview in the settings window. That can tell from the
/// answer that we know the command: older versions print nothing on stdout.
pub fn preview_sound(sound_file: &str) -> Result<()> {
    let player = play_sound(sound_file)
        .context("no sound player found (install pipewire-bin or pulseaudio-utils)")?;
    outln!("playing with {player}");
    Ok(())
}

/// Fire-and-forget the first player in `SOUND_PLAYERS` that spawns; return which.
fn play_sound(sound_file: &str) -> Option<&'static str> {
    let player = play_with_first_available(sound_file, |prog, args| {
        start_detached(Command::new(prog).args(args))
    });
    if player.is_none() {
        debug!("no sound: none of the players could be started");
    }
    player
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
        spawn(prog, &args).is_ok().then_some(*prog)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notify_send_gets_all_of_the_banner() {
        let config = Config {
            notification_timeout_ms: 1234,
            ..Config::default()
        };
        let prompt = NotificationType::PermissionPrompt;
        // A message that looks like an option comes after the end of those.
        assert_eq!(
            banner_args(&prompt, "--wait", Some("/home/u/proj"), &config),
            [
                "--urgency",
                "critical",
                "--expire-time",
                "1234",
                "--app-name",
                "Claude Code",
                "--",
                "Claude Code — Permission Required · proj",
                "--wait",
            ]
        );
    }

    #[test]
    fn each_type_has_its_own_banner() {
        const OTHER: [&str; 3] = ["normal", "Claude Code", "Claude Code needs attention."];
        for (name, expected) in [
            (
                "permission_prompt",
                [
                    "critical",
                    "Claude Code — Permission Required",
                    "Claude Code needs your permission to continue.",
                ],
            ),
            (
                "idle_prompt",
                [
                    "normal",
                    "Claude Code — Ready for Input",
                    "Claude Code is waiting for your input.",
                ],
            ),
            (
                "elicitation_dialog",
                [
                    "normal",
                    "Claude Code — Question",
                    "Claude Code has a question for you.",
                ],
            ),
            (
                "auth_success",
                [
                    "normal",
                    "Claude Code — Authenticated",
                    "Authentication successful.",
                ],
            ),
            ("elicitation_complete", OTHER),
            ("brand_new", OTHER),
            ("", OTHER),
        ] {
            let banner = |message: &str| {
                let args = banner_args(&name.into(), message, None, &Config::default());
                let [_, urgency, .., title, body] = args;
                [urgency, title, body]
            };
            let [urgency, title, _] = expected;
            assert_eq!(banner(""), expected, "{name:?}");
            // What Claude says goes before our own words.
            assert_eq!(banner("a message"), [urgency, title, "a message"]);
        }
    }

    #[test]
    fn a_type_can_have_its_own_title_and_urgency() {
        let config = Config::parse(
            "[notify.idle_prompt]\nurgency = \"critical\"\ntitle = \"Your turn\"\n\
             [notify.auth_success]\nurgency = \"low\"\ntitle = \" \"\n",
        )
        .unwrap();
        let banner = |name: &str| {
            let args = banner_args(&name.into(), "", Some("/home/u/proj"), &config);
            let [_, urgency, _, _, _, _, _, title, _] = args;
            [urgency, title]
        };
        assert_eq!(banner("idle_prompt"), ["critical", "Your turn · proj"]);
        // A banner needs a title.
        let title = "Claude Code — Authenticated · proj";
        assert_eq!(banner("auth_success"), ["low", title]);
        let title = "Claude Code — Question · proj";
        assert_eq!(banner("elicitation_dialog"), ["normal", title]);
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

    #[test]
    fn the_installer_looks_for_the_same_players() {
        // It does so before there is a binary to ask.
        const INSTALL: &str = include_str!("../scripts/install.sh");
        let names = SOUND_PLAYERS.map(|(name, _)| name);
        let search = format!("for player in {}; do", names.join(" "));
        assert!(INSTALL.contains(&search), "no {search:?}");
        let (last, others) = names.split_last().unwrap();
        let message = format!("no sound player found ({} or {last})", others.join(", "));
        assert!(INSTALL.contains(&message), "no {message:?}");
    }
}
