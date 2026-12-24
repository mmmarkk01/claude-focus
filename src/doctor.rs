/// Whether `expected_command` is registered under `hooks.<event>` in
/// settings.json (EXACT command match, matcher-agnostic). Err if the file is
/// present but unparseable — doctor reports that as a FAIL leg, never panics.
pub fn hook_registered_for(
    settings_json: &str,
    expected_command: &str,
    event: &str,
) -> Result<bool, String> {
    let v: serde_json::Value = serde_json::from_str(settings_json)
        .map_err(|e| format!("settings.json is not valid JSON: {e}"))?;
    let found = v
        .get("hooks")
        .and_then(|h| h.get(event))
        .and_then(|n| n.as_array())
        .map(|entries| {
            entries.iter().any(|entry| {
                entry
                    .get("hooks")
                    .and_then(|h| h.as_array())
                    .map(|hooks| {
                        hooks.iter().any(|h| {
                            h.get("command")
                                .and_then(|c| c.as_str())
                                .map(|c| c == expected_command)
                                .unwrap_or(false)
                        })
                    })
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false);
    Ok(found)
}

/// The tracking hooks that aren't registered for `expected_command`. Err if
/// settings.json doesn't parse: then nothing is known about the hooks.
fn missing_tracking_hooks(
    settings_json: &str,
    expected_command: &str,
) -> Result<Vec<&'static str>, String> {
    let mut missing = Vec::new();
    for event in crate::sessions::TRACKING_EVENTS {
        if !hook_registered_for(settings_json, expected_command, event)? {
            missing.push(event);
        }
    }
    Ok(missing)
}

/// The hook command install.sh registers, and Claude Code's settings file.
fn hook_paths() -> (String, String) {
    let home = std::env::var("HOME").unwrap_or_default();
    (
        format!("{home}/.local/bin/claude-focus"),
        format!("{home}/.claude/settings.json"),
    )
}

/// Whether every hook that tracks waiting sessions is registered.
pub fn tracking_hooks_registered() -> bool {
    let (command, settings) = hook_paths();
    std::fs::read_to_string(settings)
        .is_ok_and(|s| missing_tracking_hooks(&s, &command).is_ok_and(|m| m.is_empty()))
}

/// Whether `env.CLAUDE_CODE_DISABLE_TERMINAL_TITLE` == "1" in settings.json.
pub fn disable_title_env_set(settings_json: &str) -> Result<bool, String> {
    let v: serde_json::Value = serde_json::from_str(settings_json)
        .map_err(|e| format!("settings.json is not valid JSON: {e}"))?;
    Ok(v.get("env")
        .and_then(|e| e.get("CLAUDE_CODE_DISABLE_TERMINAL_TITLE"))
        .and_then(|x| x.as_str())
        .map(|s| s == "1")
        .unwrap_or(false))
}

use crate::dbus::{DEST, IFACE, OBJECT_PATH};
use crate::focus::on_path;
use std::process::{Command, Stdio};

/// The running extension's D-Bus introspection XML, or `None` when the
/// extension isn't loaded.
fn dbus_introspect() -> Option<String> {
    Command::new("gdbus")
        .args([
            "introspect",
            "--session",
            "--xml",
            "--dest",
            DEST,
            "--object-path",
            OBJECT_PATH,
        ])
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .filter(|xml| has_extension_interface(xml))
}

/// Whether introspection XML describes the extension's object. GNOME Shell
/// answers for a path that doesn't exist too, with an empty `<node>`.
fn has_extension_interface(xml: &str) -> bool {
    xml.contains(&format!("<interface name=\"{IFACE}\""))
}

/// What the running extension says about its own version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadedVersion {
    /// It has no `ExtensionVersion` method: an extension older than v5.
    PreSelfReporting,
    /// It answered with its `metadata.json` version.
    Reported(u32),
    /// It has the method, but the call failed or the reply didn't parse.
    QueryFailed,
}

/// Ask the running extension for its `metadata.json` version over D-Bus.
fn loaded_extension_version(introspection: &str) -> LoadedVersion {
    if !introspection.contains("\"ExtensionVersion\"") {
        return LoadedVersion::PreSelfReporting;
    }
    Command::new("gdbus")
        .args([
            "call",
            "--session",
            "--timeout",
            "1",
            "--dest",
            DEST,
            "--object-path",
            OBJECT_PATH,
            "--method",
            &format!("{IFACE}.ExtensionVersion"),
        ])
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| parse_uint32_reply(&String::from_utf8_lossy(&o.stdout)))
        .map_or(LoadedVersion::QueryFailed, LoadedVersion::Reported)
}

/// Parse gdbus's reply for a single `u`, e.g. `"(uint32 5,)"`.
pub fn parse_uint32_reply(stdout: &str) -> Option<u32> {
    stdout
        .trim()
        .trim_start_matches('(')
        .trim_end_matches(')')
        .trim_end_matches(',')
        .trim()
        .trim_start_matches("uint32")
        .trim()
        .parse()
        .ok()
}

/// The integer `version` of an extension `metadata.json`.
pub fn metadata_version(metadata_json: &str) -> Option<u32> {
    serde_json::from_str::<serde_json::Value>(metadata_json)
        .ok()?
        .get("version")?
        .as_u64()
        .and_then(|v| u32::try_from(v).ok())
}

/// The first extension version that reports itself over D-Bus.
const FIRST_SELF_REPORTING_VERSION: u32 = 5;

/// The doctor line comparing the running extension with the installed one:
/// `(ok, label, note)`, where `ok = false` prints a WARN. It only says the two
/// match after actually comparing them; when either version can't be learned
/// it says the check was unavailable instead of claiming a match or a stale
/// extension.
pub fn extension_version_check(
    loaded: LoadedVersion,
    installed: Option<u32>,
) -> (bool, String, String) {
    const UNAVAILABLE: &str = "extension version check unavailable";
    let relogin = "log out/in to load it (until then the old version keeps running)";
    let Some(i) = installed else {
        return (
            false,
            UNAVAILABLE.into(),
            "couldn't read the version from the installed extension's metadata.json — reinstall the extension (make ext) if it's missing".into(),
        );
    };
    match loaded {
        LoadedVersion::Reported(l) if l == i => {
            (true, format!("running extension is the installed one (v{l})"), String::new())
        }
        LoadedVersion::Reported(l) if l < i => (
            false,
            format!("running extension v{l} is older than the installed v{i}"),
            format!("{relogin} — not needed if only the settings window changed since v{l}: close and reopen that window instead"),
        ),
        LoadedVersion::Reported(l) => (
            false,
            format!("running extension v{l} is newer than the installed v{i}"),
            "the installed files are older than what's running; the next log-in loads them — reinstall the extension (make ext or claude-focus update)".into(),
        ),
        LoadedVersion::PreSelfReporting if i >= FIRST_SELF_REPORTING_VERSION => (
            false,
            format!("running extension is older than the installed v{i}"),
            relogin.into(),
        ),
        LoadedVersion::PreSelfReporting => (
            false,
            UNAVAILABLE.into(),
            format!("the running extension can't report its version (installed v{i} predates v{FIRST_SELF_REPORTING_VERSION}) — reinstall the extension (make ext)"),
        ),
        LoadedVersion::QueryFailed => (
            false,
            UNAVAILABLE.into(),
            "the running extension didn't answer its version query — re-run doctor; if it persists, log out/in".into(),
        ),
    }
}

/// The doctor line for the desktop: `(ok, note)`, where `ok = false` prints a
/// WARN. On any other desktop than GNOME, alerts don't try to raise the window.
fn desktop_check(current_desktop: Option<&str>) -> (bool, String) {
    let found = match current_desktop {
        Some(d) if !d.is_empty() => format!("is \"{d}\""),
        _ => "isn't set".to_string(),
    };
    (
        crate::focus::is_gnome(current_desktop),
        format!("auto-focus is off: it needs GNOME, and XDG_CURRENT_DESKTOP {found}"),
    )
}

fn extension_enabled() -> bool {
    Command::new("gnome-extensions")
        .args(["list", "--enabled"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).contains("focus-by-pid@claude.local"))
        .unwrap_or(false)
}

/// A TOML error with its reason right after the position, then the quoted line
/// from the file. toml prints the reason last, on lines of its own that aren't
/// indented, and the settings window drops those.
fn describe_toml_error(e: &toml::de::Error) -> String {
    let reason = match e.message().trim() {
        // toml gives none for e.g. `mode =` at the very end of the file.
        "" => "unexpected character or end of file".to_string(),
        message => message.lines().collect::<Vec<_>>().join(", "),
    };
    let full = e.to_string();
    let before_reason = full
        .trim_end()
        .strip_suffix(e.message().trim_end())
        .unwrap_or_default();
    match before_reason.trim_end().split_once('\n') {
        Some((position, excerpt)) => format!("{position}: {reason}\n{excerpt}"),
        None => reason,
    }
}

fn line(ok: bool, label: &str, fix: &str) {
    if ok {
        println!("  [PASS] {label}");
    } else {
        println!("  [FAIL] {label}\n         fix: {fix}");
    }
}

fn warn_line(ok: bool, label: &str, note: &str) {
    if ok {
        println!("  [PASS] {label}");
    } else {
        println!("  [WARN] {label}\n         {note}");
    }
}

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    println!("claude-focus doctor\n");

    // The config can be read and parses (prints the error, never panics). The
    // checks below judge `effective`: the defaults when it doesn't, as alerts do.
    let cfg_path = crate::config::config_path();
    let effective: crate::config::Config = match crate::config_cmd::read_config(&cfg_path) {
        Ok(Some(c)) => match toml::from_str(&c) {
            Ok(cfg) => {
                line(true, "config parses", "");
                cfg
            }
            Err(e) => {
                line(
                    false,
                    "config parses",
                    &format!("fix the TOML error: {}", describe_toml_error(&e)),
                );
                crate::config::Config::default()
            }
        },
        Ok(None) => {
            line(true, "config parses (none yet — defaults in use)", "");
            crate::config::Config::default()
        }
        Err(e) => {
            line(false, "config parses", &e);
            crate::config::Config::default()
        }
    };

    // Master switch: off is a deliberate choice, so it's a warning, not a fail.
    warn_line(
        effective.enabled,
        "claude-focus is on",
        "it's switched off — notifications are ignored. Turn on: claude-focus on",
    );

    // Sound file exists when play_sound is on (read-only — does not touch the
    // notify.rs emission path, which Phase 2.7 owns).
    if effective.play_sound {
        match effective.sound_file {
            Some(ref sf) => line(
                std::path::Path::new(sf).exists(),
                "sound file exists",
                "set sound_file to a real path or play_sound=false",
            ),
            None => line(
                false,
                "sound file set",
                "set sound_file or play_sound=false",
            ),
        }
    }

    // The desktop allows auto-focus, unless the user chose notifications only.
    if effective.mode != crate::config::Mode::NotifyOnly {
        let (ok, note) = desktop_check(crate::focus::current_desktop().as_deref());
        warn_line(ok, "desktop is GNOME", &note);
    }

    // Dependencies on PATH.
    let gdbus = on_path("gdbus");
    line(
        on_path("notify-send"),
        "notify-send on PATH",
        "install libnotify-bin",
    );
    let player = crate::notify::SOUND_PLAYERS
        .iter()
        .map(|(prog, _)| *prog)
        .find(|prog| on_path(prog));
    match player {
        Some(p) => line(true, &format!("sound player on PATH ({p})"), ""),
        None if effective.play_sound => line(
            false,
            "sound player on PATH (pw-play/paplay/canberra-gtk-play/ffplay)",
            "install pipewire-bin or pulseaudio-utils (or set play_sound=false)",
        ),
        None => {} // sound is off, so none is needed
    }
    line(gdbus, "gdbus on PATH", "install libglib2.0-bin");

    // Extension reachable over D-Bus (depends on gdbus; report once).
    if gdbus {
        let introspection = dbus_introspect();
        line(
            introspection.is_some(),
            "extension answering on D-Bus",
            "log out/in or restart GNOME Shell to load the extension",
        );
        if let Some(xml) = introspection {
            let home = std::env::var("HOME").unwrap_or_default();
            let installed = std::fs::read_to_string(format!(
                "{home}/.local/share/gnome-shell/extensions/focus-by-pid@claude.local/metadata.json"
            ))
            .ok()
            .and_then(|m| metadata_version(&m));
            let (ok, label, note) =
                extension_version_check(loaded_extension_version(&xml), installed);
            warn_line(ok, &label, &note);
        }
    }

    // Extension enabled.
    line(
        extension_enabled(),
        "extension enabled",
        "gnome-extensions enable focus-by-pid@claude.local",
    );

    // Hook registered (exact match to install.sh; tolerant of malformed JSON).
    let (expected_command, settings) = hook_paths();
    match std::fs::read_to_string(&settings) {
        Ok(s) => {
            match hook_registered_for(&s, &expected_command, "Notification") {
                Ok(true) => line(true, "Notification hook registered", ""),
                Ok(false) => line(
                    false,
                    "Notification hook registered",
                    "re-run scripts/install.sh",
                ),
                Err(e) => line(false, "settings.json parses", &e),
            }
            match hook_registered_for(&s, &expected_command, "SessionStart") {
                Ok(true) => line(true, "SessionStart hook registered (title tagging)", ""),
                Ok(false) => line(
                    false,
                    "SessionStart hook registered (title tagging)",
                    "re-run scripts/install.sh to enable precise window matching",
                ),
                Err(_) => {} // already reported by the Notification parse above
            }
            if effective.waiting_list {
                // A parse error was already reported by the Notification parse above.
                if let Ok(missing) = missing_tracking_hooks(&s, &expected_command) {
                    warn_line(
                        missing.is_empty(),
                        "hooks for the list of waiting sessions registered",
                        &format!(
                            "missing {} — sessions may not be listed, and alerts for prompts can come about 5 s later. Run install.sh --hooks (needs Claude Code 2.1.101 or newer), or set waiting_list=false",
                            missing.join(", ")
                        ),
                    );
                }
            }
            match disable_title_env_set(&s) {
                Ok(true) => warn_line(true, "CLAUDE_CODE_DISABLE_TERMINAL_TITLE set", ""),
                Ok(false) => warn_line(
                    false,
                    "CLAUDE_CODE_DISABLE_TERMINAL_TITLE set",
                    "optional: set env.CLAUDE_CODE_DISABLE_TERMINAL_TITLE=1 for precise window matching (without it: PID fallback, and alerts even for the session you're looking at)",
                ),
                Err(_) => {}
            }
        }
        Err(_) => line(
            false,
            "Notification hook registered",
            "run scripts/install.sh",
        ),
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses_gdbus_uint32_reply() {
        assert_eq!(super::parse_uint32_reply("(uint32 5,)\n"), Some(5));
        assert_eq!(super::parse_uint32_reply("(5,)"), Some(5));
        assert_eq!(super::parse_uint32_reply(""), None);
        assert_eq!(super::parse_uint32_reply("(true,)"), None);
    }

    #[test]
    fn reads_metadata_version() {
        assert_eq!(
            super::metadata_version(r#"{"uuid":"x","version":5}"#),
            Some(5)
        );
        assert_eq!(super::metadata_version(r#"{"version":"5"}"#), None);
        assert_eq!(super::metadata_version("not json"), None);
    }

    #[test]
    fn version_check_passes_only_on_an_actual_match() {
        use super::{extension_version_check as check, LoadedVersion::*};
        let (ok, label, _) = check(Reported(5), Some(5));
        assert!(ok);
        assert_eq!(label, "running extension is the installed one (v5)");
    }

    #[test]
    fn empty_introspection_is_not_the_extension() {
        // What GNOME Shell returns when the extension isn't loaded.
        assert!(!super::has_extension_interface("<node>\n</node>\n"));
        assert!(super::has_extension_interface(
            "<node>\n  <interface name=\"org.gnome.Shell.Extensions.FocusByPid\">\n"
        ));
    }

    #[test]
    fn version_check_warns_stale_when_loaded_is_older() {
        use super::{extension_version_check as check, LoadedVersion::*};
        let (ok, label, note) = check(Reported(5), Some(6));
        assert!(!ok);
        assert_eq!(label, "running extension v5 is older than the installed v6");
        assert!(note.contains("log out/in to load it"), "{note}");
        // It can't see which files changed, so it names the case that needs no log-out.
        assert!(
            note.contains("not needed if only the settings window changed since v5"),
            "{note}"
        );
        // Pre-v5 extensions can't report: stale once a self-reporting one is installed.
        // More than the settings window changed since then, so the log-out is unconditional.
        let (ok, label, note) = check(PreSelfReporting, Some(5));
        assert!(!ok);
        assert_eq!(label, "running extension is older than the installed v5");
        assert!(note.contains("log out/in to load it"), "{note}");
        assert!(!note.contains("not needed"), "{note}");
    }

    #[test]
    fn version_check_names_a_newer_running_extension() {
        use super::{extension_version_check as check, LoadedVersion::*};
        let (ok, label, _) = check(Reported(7), Some(6));
        assert!(!ok);
        assert_eq!(label, "running extension v7 is newer than the installed v6");
    }

    #[test]
    fn version_check_unavailable_is_neither_match_nor_stale() {
        use super::{extension_version_check as check, LoadedVersion::*};
        for (loaded, installed) in [
            (Reported(5), None),
            (PreSelfReporting, None),
            (QueryFailed, None),
            // A failed query is not a pre-v5 extension.
            (QueryFailed, Some(5)),
            (PreSelfReporting, Some(4)),
        ] {
            let (ok, label, note) = check(loaded, installed);
            assert!(!ok, "{loaded:?}/{installed:?}");
            assert_eq!(label, "extension version check unavailable");
            assert!(
                !note.contains("log out/in to load it"),
                "{loaded:?}/{installed:?}"
            );
        }
    }

    use super::*;

    const EXPECTED: &str = "/home/u/.local/bin/claude-focus";
    const WITH_HOOK: &str = r#"{"hooks":{"Notification":[{"matcher":"*","hooks":[{"type":"command","command":"/home/u/.local/bin/claude-focus"}]}]}}"#;
    const WRONG_PATH: &str = r#"{"hooks":{"Notification":[{"matcher":"*","hooks":[{"type":"command","command":"/usr/bin/not-claude-focus"}]}]}}"#;
    const WITH_SS: &str = r#"{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"/home/u/.local/bin/claude-focus"}]}]}}"#;

    #[test]
    fn detects_registered_hook() {
        assert_eq!(
            hook_registered_for(WITH_HOOK, EXPECTED, "Notification"),
            Ok(true)
        );
    }

    #[test]
    fn rejects_a_different_command_path() {
        // ends_with("claude-focus") would wrongly PASS this; exact match rejects it.
        assert_eq!(
            hook_registered_for(WRONG_PATH, EXPECTED, "Notification"),
            Ok(false)
        );
    }

    #[test]
    fn malformed_json_is_err_not_panic() {
        assert!(hook_registered_for("{not json", EXPECTED, "Notification").is_err());
    }

    #[test]
    fn detects_session_start_hook() {
        assert_eq!(
            hook_registered_for(WITH_SS, EXPECTED, "SessionStart"),
            Ok(true)
        );
    }

    #[test]
    fn session_start_absent_when_only_notification() {
        assert_eq!(
            hook_registered_for(WITH_HOOK, EXPECTED, "SessionStart"),
            Ok(false)
        );
    }

    #[test]
    fn disable_title_env_detected() {
        assert_eq!(
            disable_title_env_set(r#"{"env":{"CLAUDE_CODE_DISABLE_TERMINAL_TITLE":"1"}}"#),
            Ok(true)
        );
    }

    #[test]
    fn disable_title_env_absent() {
        assert_eq!(disable_title_env_set("{}"), Ok(false));
        assert_eq!(
            disable_title_env_set(r#"{"env":{"CLAUDE_CODE_DISABLE_TERMINAL_TITLE":"0"}}"#),
            Ok(false)
        );
    }

    #[test]
    fn missing_tracking_hooks_does_not_judge_broken_json() {
        assert!(super::missing_tracking_hooks("{ not json", EXPECTED).is_err());
        assert_eq!(
            super::missing_tracking_hooks("{}", EXPECTED),
            Ok(crate::sessions::TRACKING_EVENTS.to_vec())
        );
    }

    #[test]
    fn a_toml_reason_over_several_lines_stays_next_to_the_position() {
        let e = toml::from_str::<crate::config::Config>("[ broken\n").unwrap_err();
        assert!(e.message().contains('\n'), "{e:?}");
        let text = super::describe_toml_error(&e);
        let first = text.lines().next().unwrap_or_default();
        assert!(
            first.starts_with("TOML parse error at line 1, column "),
            "{text}"
        );
        assert!(
            first.ends_with(&format!(": {}", e.message().replace('\n', ", "))),
            "{text}"
        );
        assert!(text.contains("1 | [ broken"), "{text}");
    }

    #[test]
    fn a_toml_error_without_a_reason_still_says_something() {
        let e = toml::from_str::<crate::config::Config>("mode =").unwrap_err();
        assert_eq!(e.message(), "");
        let text = super::describe_toml_error(&e);
        assert_eq!(
            text.lines().next(),
            Some("TOML parse error at line 1, column 7: unexpected character or end of file")
        );
        assert!(text.contains("1 | mode ="), "{text}");
    }

    #[test]
    fn a_toml_error_without_a_position_is_its_reason() {
        let e = <toml::de::Error as serde::de::Error>::custom("no position");
        assert_eq!(super::describe_toml_error(&e), "no position");
    }
}
