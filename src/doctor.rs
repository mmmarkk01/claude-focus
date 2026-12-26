//! `claude-focus doctor`: check everything an alert depends on, and say how to
//! fix what's wrong. What alerts don't use in this mode or on this desktop is
//! left out: it can't be why one didn't come.

use crate::claude_settings::ClaudeSettings;
use crate::config::{config_path, read_text, Config, Mode};
use crate::dbus::{self, IFACE};
use crate::extension;
use crate::focus::{on_path, Backend};
use crate::gnome_x11::GnomeOnX11;
use crate::installed;
use crate::kwin::KWin;
use crate::notify::SOUND_PLAYERS;
use crate::output::outln;
use crate::process_tree::{our_terminal, OurTerminal};
use crate::sway::Sway;
use crate::windows::{self, Desktop};
use crate::x11::X11;
use anyhow::{ensure, Result};
use serde::Serialize;
use std::fmt;
use std::path::{Path, PathBuf};

/// The fix for what a user needs next to the installed files.
const SETUP: &str = "claude-focus setup";

/// One row of the report. The settings window reads them as JSON (`doctorRows` in
/// extension/cliOutput.js).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "level", rename_all = "lowercase")]
enum Check {
    Pass {
        label: String,
    },
    /// Something to know about, which may be what the user wants.
    Warn {
        label: String,
        note: String,
    },
    Fail {
        label: String,
        fix: String,
    },
}

impl Check {
    fn pass(label: impl Into<String>) -> Self {
        Self::Pass {
            label: label.into(),
        }
    }

    fn warn(label: impl Into<String>, note: impl Into<String>) -> Self {
        Self::Warn {
            label: label.into(),
            note: note.into(),
        }
    }

    fn fail(label: impl Into<String>, fix: impl Into<String>) -> Self {
        Self::Fail {
            label: label.into(),
            fix: fix.into(),
        }
    }

    /// The same, but something wrong isn't in the way of alerts. `more` goes after
    /// how to fix it.
    fn or_warn(self, more: &str) -> Self {
        match self {
            Self::Fail { label, fix } => Self::warn(label, format!("{fix}{more}")),
            other => other,
        }
    }

    fn warn_unless(ok: bool, label: &str, note: &str) -> Self {
        if ok {
            Self::pass(label)
        } else {
            Self::warn(label, note)
        }
    }

    fn fail_unless(ok: bool, label: &str, fix: &str) -> Self {
        if ok {
            Self::pass(label)
        } else {
            Self::fail(label, fix)
        }
    }
}

impl fmt::Display for Check {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Pass { label } => write!(f, "  [PASS] {label}"),
            Self::Warn { label, note } => write!(f, "  [WARN] {label}\n         {note}"),
            Self::Fail { label, fix } => write!(f, "  [FAIL] {label}\n         fix: {fix}"),
        }
    }
}

/// Print the report. A failed check is an error, for scripts; a warning isn't.
pub fn run(json: bool) -> Result<()> {
    let mut report = Vec::new();
    // Group by group, because asking the desktop can take a while.
    let mut add = |checks: Vec<Check>| {
        if !json {
            for check in &checks {
                outln!("{check}");
            }
        }
        report.extend(checks);
    };
    if !json {
        outln!("claude-focus doctor\n");
    }
    let (config, parses) = check_config_file();
    add(vec![parses]);
    add(check_copies(&installed::in_the_way_of_a_package())
        .into_iter()
        .collect());
    add(check_settings(&config));
    if config.mode.notifies() {
        add(check_programs(&config));
    }
    // Unless the user chose notifications only.
    if config.mode.focuses() {
        let backend = Backend::detect();
        let can_raise = backend.is_ok();
        match backend {
            Ok(Backend::GnomeShell { on_x11 }) => {
                add(vec![Check::pass("desktop is GNOME")]);
                add(check_gnome(on_x11));
            }
            Ok(Backend::Sway) => add(vec![check_desktop::<Sway>()]),
            Ok(Backend::KWin) => add(vec![check_desktop::<KWin>()]),
            Ok(Backend::X11) => add(vec![check_desktop::<X11>()]),
            Err(missing) => add(vec![no_auto_focus(&missing, config.mode)]),
        }
        if can_raise {
            let terminal = our_terminal(&config.extra_terminals);
            add(check_terminal(terminal).into_iter().collect());
        }
    }
    add(check_hooks(&config));

    if json {
        outln!("{:#}", serde_json::json!({ "checks": report }));
    }
    let failed = report
        .iter()
        .filter(|check| matches!(check, Check::Fail { .. }))
        .count();
    ensure!(failed == 0, "{failed} of {} checks failed", report.len());
    Ok(())
}

/// Whether the config can be read and parses. The other checks judge the config
/// this returns: the defaults when it doesn't, as alerts do.
fn check_config_file() -> (Config, Check) {
    const LABEL: &str = "config parses";
    let contents = match config_path().and_then(|path| read_text(&path)) {
        Ok(Some(contents)) => contents,
        Ok(None) => {
            let check = Check::pass("config parses (none yet — defaults in use)");
            return (Config::default(), check);
        }
        Err(e) => return (Config::default(), Check::fail(LABEL, format!("{e:#}"))),
    };
    match Config::parse(&contents) {
        Ok(config) => (config, Check::pass(LABEL)),
        Err(e) => {
            let fix = format!("fix the TOML error: {e:#}");
            (Config::default(), Check::fail(LABEL, fix))
        }
    }
}

/// Whether there are files in the home folder that are used instead of a
/// package's.
fn check_copies(in_the_way: &[PathBuf]) -> Option<Check> {
    let files: Vec<_> = in_the_way.iter().map(|f| f.to_string_lossy()).collect();
    (!files.is_empty()).then(|| {
        Check::warn(
            "claude-focus is installed twice",
            format!("there is a package, but these go first: {0}. To use the package: rm -r {0}, then claude-focus setup. Or remove the package", files.join(" ")),
        )
    })
}

/// What the settings ask for, and whether that can work here.
fn check_settings(config: &Config) -> Vec<Check> {
    // Master switch: off is a deliberate choice, so it's a warning, not a fail.
    let mut checks = vec![Check::warn_unless(
        config.enabled,
        "claude-focus is on",
        "it's switched off — notifications are ignored. Turn on: claude-focus on",
    )];
    if config.mode.notifies() && config.play_sound {
        checks.push(match &config.sound_file {
            Some(file) => Check::fail_unless(
                Path::new(file).exists(),
                "sound file exists",
                "set sound_file to a real path or play_sound=false",
            ),
            None => Check::fail("sound file set", "set sound_file or play_sound=false"),
        });
        for (notification_type, own) in &config.notify {
            if own.sound.is_none() || !config.alerts_for(notification_type) {
                continue;
            }
            if let Some(file) = config.sound_for(notification_type) {
                checks.push(Check::fail_unless(
                    Path::new(file).exists(),
                    &format!("sound file for {notification_type} exists"),
                    &format!("set notify.{notification_type}.sound to a real path or \"none\""),
                ));
            }
        }
    }
    for problem in &config.problems {
        checks.push(Check::warn("a setting can't be used", problem));
    }
    checks
}

/// Without a backend, alerts don't try to raise the window. That can be fine,
/// unless raising it is all that `mode` has them do.
fn no_auto_focus(missing: &str, mode: Mode) -> Check {
    const LABEL: &str = "auto-focus works on this desktop";
    let off = format!("auto-focus is off: {missing}");
    if mode.notifies() {
        Check::warn(LABEL, off)
    } else {
        Check::fail(
            LABEL,
            format!(
                "claude-focus config set mode notify-only — alerts do nothing now, because {off}"
            ),
        )
    }
}

/// Whether the desktop lets us look for the terminal's window.
fn check_desktop<D: Desktop>() -> Check {
    let label = format!("auto-focus works on this desktop ({})", D::NAME);
    match windows::check::<D>() {
        Ok(()) => Check::pass(label),
        Err(e) => Check::fail(label, format!("{e:#}")),
    }
}

/// Whether we know the terminal that we run in, if we run in one. Its windows are
/// where alerts look if no title has the session's mark.
fn check_terminal(terminal: OurTerminal) -> Option<Check> {
    const LABEL: &str = "terminal recognized";
    match terminal {
        OurTerminal::Found { pid, name } => {
            Some(Check::pass(format!("{LABEL} ({name}, process {pid})")))
        }
        OurTerminal::Unknown(above) => Some(Check::warn(
            LABEL,
            format!(
                "without that, only the mark in its title tells which window to raise. If your terminal is one of these, add its name to extra_terminals: {}",
                above.join(", ")
            ),
        )),
        OurTerminal::None => None,
    }
}

/// The programs that show the banner and play the sound.
fn check_programs(config: &Config) -> Vec<Check> {
    let mut checks = vec![Check::fail_unless(
        on_path("notify-send"),
        "notify-send on PATH",
        "install libnotify-bin",
    )];
    let player = SOUND_PLAYERS
        .iter()
        .map(|(prog, _)| *prog)
        .find(|prog| on_path(prog));
    match player {
        Some(p) => checks.push(Check::pass(format!("sound player on PATH ({p})"))),
        None if config.play_sound => checks.push(Check::fail(
            format!(
                "sound player on PATH ({})",
                SOUND_PLAYERS.map(|(prog, _)| prog).join("/")
            ),
            "install pipewire-bin or pulseaudio-utils (or set play_sound=false)",
        )),
        None => {} // sound is off, so none is needed
    }
    checks
}

/// The GNOME Shell extension, and what auto-focus uses without it.
fn check_gnome(on_x11: bool) -> Vec<Check> {
    let extension = check_extension();
    let enabled = check_extension_enabled();
    if !on_x11 || matches!(extension[0], Check::Pass { .. }) {
        return [extension, vec![enabled]].concat();
    }
    let x11 = check_desktop::<GnomeOnX11>();
    if matches!(x11, Check::Fail { .. }) {
        return [extension, vec![enabled, x11]].concat();
    }
    const MISSING: &str = ". Without it auto-focus still works, but the tile, the settings window and the list of waiting sessions aren't there";
    let extension = extension.into_iter().map(|check| check.or_warn(MISSING));
    extension.chain([enabled.or_warn(""), x11]).collect()
}

/// The GNOME Shell extension: loaded and up to date.
fn check_extension() -> Vec<Check> {
    const ANSWERING: &str = "extension answering on D-Bus";
    let metadata = installed_metadata();
    match dbus::introspect() {
        Some(xml) if has_extension_interface(&xml) => vec![
            Check::pass(ANSWERING),
            check_extension_version(
                loaded_extension_version(&xml),
                metadata.as_deref().and_then(metadata_version),
            ),
        ],
        answer => {
            // Only a Shell that answered can say which version it is.
            let shell = answer.and_then(|_| dbus::shell_version());
            let fix = how_to_load(shell.as_deref(), metadata.as_deref());
            vec![Check::fail(ANSWERING, fix)]
        }
    }
}

/// How to get the installed extension running in GNOME Shell version `shell`.
/// The Shell doesn't load an extension that isn't made for its version, and
/// logging out doesn't change that.
fn how_to_load(shell: Option<&str>, metadata: Option<&str>) -> String {
    const RELOGIN: &str = "log out/in or restart GNOME Shell to load the extension";
    let Some(shell) = shell else {
        return RELOGIN.into();
    };
    let supported = metadata.and_then(supported_shells).unwrap_or_default();
    if supported.is_empty() || supports(&supported, shell) {
        return format!("{RELOGIN} (GNOME Shell {shell} is running)");
    }
    // Later versions of the extension are for newer Shells, not for older ones.
    match supported.iter().filter_map(|v| major(v)).min() {
        Some(oldest) if major(shell).is_some_and(|m| m < oldest) => format!(
            "upgrade GNOME — GNOME Shell {shell} is running, but the extension needs {oldest} or newer"
        ),
        _ => format!(
            "update claude-focus — GNOME Shell {shell} is running, but the installed extension is only for {}",
            supported.join(", ")
        ),
    }
}

/// The first number of a GNOME Shell version.
fn major(version: &str) -> Option<u32> {
    version.split('.').next()?.parse().ok()
}

/// Whether GNOME Shell version `shell` loads an extension made for `supported`.
/// Same rule as `_isOutOfDate` in the Shell's extensionSystem.js.
fn supports(supported: &[String], shell: &str) -> bool {
    let major = shell.split('.').next().unwrap_or(shell);
    supported.iter().any(|version| version.starts_with(major))
}

fn check_extension_enabled() -> Check {
    const LABEL: &str = "extension enabled";
    match extension::state() {
        extension::State::On => Check::pass(LABEL),
        extension::State::OnAfterLogin => Check::pass(format!("{LABEL} (from your next log-in)")),
        extension::State::Off => Check::fail(LABEL, SETUP),
    }
}

/// Our hooks in Claude Code's settings.json (exact match to what adds them).
fn check_hooks(config: &Config) -> Vec<Check> {
    const NOTIFICATION: &str = "Notification hook registered";
    let settings = match ClaudeSettings::load() {
        Ok(Some(settings)) => settings,
        Ok(None) => return vec![Check::fail(NOTIFICATION, SETUP)],
        // Nothing is known about the hooks then, so this is all there is to say.
        Err(e) => return vec![Check::fail("settings.json parses", format!("{e:#}"))],
    };
    let mut checks = vec![
        Check::fail_unless(settings.has_hook("Notification"), NOTIFICATION, SETUP),
        Check::fail_unless(
            settings.has_hook("SessionStart"),
            "SessionStart hook registered (title tagging)",
            SETUP,
        ),
    ];
    if config.waiting_list {
        let missing = settings.missing_tracking_hooks();
        checks.push(Check::warn_unless(
            missing.is_empty(),
            "hooks for the list of waiting sessions registered",
            &format!(
                "missing {} — sessions may not be listed, and alerts for prompts can come about 5 s later. Run claude-focus setup (needs Claude Code 2.1.101 or newer), or set waiting_list=false",
                missing.join(", ")
            ),
        ));
    }
    checks
}

/// Whether introspection XML describes the extension's object. GNOME Shell
/// answers for a path that doesn't exist too, with an empty `<node>`.
pub fn has_extension_interface(xml: &str) -> bool {
    xml.contains(&format!("<interface name=\"{IFACE}\""))
}

/// What the running extension says about its own version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoadedVersion {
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
    dbus::extension_version().map_or(LoadedVersion::QueryFailed, LoadedVersion::Reported)
}

/// The integer `version` of an extension `metadata.json`.
fn metadata_version(metadata_json: &str) -> Option<u32> {
    serde_json::from_str::<serde_json::Value>(metadata_json)
        .ok()?
        .get("version")?
        .as_u64()
        .and_then(|v| u32::try_from(v).ok())
}

/// The GNOME Shell versions in an extension `metadata.json`.
fn supported_shells(metadata_json: &str) -> Option<Vec<String>> {
    let mut metadata: serde_json::Value = serde_json::from_str(metadata_json).ok()?;
    serde_json::from_value(metadata.get_mut("shell-version")?.take()).ok()
}

/// The `metadata.json` of the extension's files, which the Shell loads at the
/// next log-in.
fn installed_metadata() -> Option<String> {
    let dir = extension::folders().find(|dir| dir.exists())?;
    read_text(&dir.join("metadata.json")).ok()?
}

/// The first extension version that reports itself over D-Bus.
const FIRST_SELF_REPORTING_VERSION: u32 = 5;

/// Compare the running extension with the installed one. It only says the two
/// match after actually comparing them; when either version can't be learned it
/// says the check was unavailable instead of claiming a match or a stale
/// extension.
fn check_extension_version(loaded: LoadedVersion, installed: Option<u32>) -> Check {
    const UNAVAILABLE: &str = "extension version check unavailable";
    const RELOGIN: &str = "log out/in to load it (until then the old version keeps running)";
    let Some(i) = installed else {
        return Check::warn(
            UNAVAILABLE,
            "couldn't read the version from the installed extension's metadata.json — reinstall claude-focus if it's missing",
        );
    };
    match loaded {
        LoadedVersion::Reported(l) if l == i => {
            Check::pass(format!("running extension is the installed one (v{l})"))
        }
        LoadedVersion::Reported(l) if l < i => Check::warn(
            format!("running extension v{l} is older than the installed v{i}"),
            format!("{RELOGIN} — not needed if only the settings window changed since v{l}: close and reopen that window instead"),
        ),
        LoadedVersion::Reported(l) => Check::warn(
            format!("running extension v{l} is newer than the installed v{i}"),
            "the installed files are older than what's running; the next log-in loads them — reinstall or update claude-focus",
        ),
        LoadedVersion::PreSelfReporting if i >= FIRST_SELF_REPORTING_VERSION => Check::warn(
            format!("running extension is older than the installed v{i}"),
            RELOGIN,
        ),
        LoadedVersion::PreSelfReporting => Check::warn(
            UNAVAILABLE,
            format!("the running extension can't report its version (installed v{i} predates v{FIRST_SELF_REPORTING_VERSION}) — reinstall claude-focus"),
        ),
        LoadedVersion::QueryFailed => Check::warn(
            UNAVAILABLE,
            "the running extension didn't answer its version query — re-run doctor; if it persists, log out/in",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use LoadedVersion::{PreSelfReporting, QueryFailed, Reported};

    #[test]
    fn rows_print_as_the_settings_window_reads_them() {
        assert_eq!(Check::pass("a").to_string(), "  [PASS] a");
        assert_eq!(Check::warn("a", "b").to_string(), "  [WARN] a\n         b");
        assert_eq!(
            Check::fail("a", "b").to_string(),
            "  [FAIL] a\n         fix: b"
        );
    }

    #[test]
    fn an_unknown_terminal_is_a_warning_that_names_the_processes() {
        let row = |terminal| check_terminal(terminal).map(|check| check.to_string());
        let names = ["zsh", "code", "systemd"].map(String::from).to_vec();
        assert_eq!(
            row(OurTerminal::Unknown(names)).unwrap(),
            "  [WARN] terminal recognized\n         without that, only the mark in its title tells which window to raise. If your terminal is one of these, add its name to extra_terminals: zsh, code, systemd"
        );
        assert_eq!(row(OurTerminal::None), None);
    }

    /// The label and the note of a warning.
    fn warning(check: Check) -> (String, String) {
        match check {
            Check::Warn { label, note } => (label, note),
            other => panic!("not a warning: {other:?}"),
        }
    }

    #[test]
    fn reads_metadata_version() {
        assert_eq!(metadata_version(r#"{"uuid":"x","version":5}"#), Some(5));
        assert_eq!(metadata_version(r#"{"version":"5"}"#), None);
        assert_eq!(metadata_version("not json"), None);
    }

    #[test]
    fn an_extension_for_other_shells_needs_an_update_not_a_relogin() {
        let metadata = Some(r#"{"version":12,"shell-version":["45","46"]}"#);
        assert_eq!(
            how_to_load(Some("49.1"), metadata),
            "update claude-focus — GNOME Shell 49.1 is running, but the installed extension is only for 45, 46"
        );
        // No version of claude-focus helps an older one.
        for shell in ["42.9", "3.38.4"] {
            assert_eq!(
                how_to_load(Some(shell), metadata),
                format!("upgrade GNOME — GNOME Shell {shell} is running, but the extension needs 45 or newer")
            );
        }
        // One that fits isn't loaded yet. Pre-releases are called "46.rc".
        for shell in ["46", "46.10", "46.rc"] {
            assert_eq!(
                how_to_load(Some(shell), metadata),
                format!("log out/in or restart GNOME Shell to load the extension (GNOME Shell {shell} is running)")
            );
        }
    }

    #[test]
    fn a_relogin_is_the_advice_while_the_versions_are_unknown() {
        const RELOGIN: &str = "log out/in or restart GNOME Shell to load the extension";
        let metadata = Some(r#"{"shell-version":["45"]}"#);
        assert_eq!(how_to_load(None, metadata), RELOGIN);
        for unknown in [
            None,
            Some("not json"),
            Some("{}"),
            Some(r#"{"shell-version":45}"#),
        ] {
            assert_eq!(
                how_to_load(Some("49.1"), unknown),
                format!("{RELOGIN} (GNOME Shell 49.1 is running)")
            );
        }
    }

    #[test]
    fn the_extension_has_the_same_id_everywhere() {
        let metadata = include_str!("../extension/metadata.json");
        let metadata: serde_json::Value = serde_json::from_str(metadata).unwrap();
        assert_eq!(metadata["uuid"], extension::ID);
        // GNOME Shell only loads it from a folder with that name.
        const FOLDER: &str = "gnome-shell/extensions/";
        for (script, commands) in [
            (include_str!("../scripts/install.sh"), &[FOLDER][..]),
            (
                include_str!("../scripts/uninstall.sh"),
                &[FOLDER, "gnome-extensions disable "],
            ),
        ] {
            for command in commands {
                let mut uses = script.split(command).skip(1).peekable();
                assert!(uses.peek().is_some(), "no {command:?}");
                for id in uses {
                    let line = id.lines().next().unwrap();
                    assert!(id.starts_with(extension::ID), "{command}{line}");
                }
            }
        }
    }

    #[test]
    fn empty_introspection_is_not_the_extension() {
        // What GNOME Shell returns when the extension isn't loaded.
        assert!(!has_extension_interface("<node>\n</node>\n"));
        assert!(has_extension_interface(
            "<node>\n  <interface name=\"org.gnome.Shell.Extensions.FocusByPid\">\n"
        ));
    }

    #[test]
    fn version_check_passes_only_on_an_actual_match() {
        assert_eq!(
            check_extension_version(Reported(5), Some(5)),
            Check::pass("running extension is the installed one (v5)")
        );
    }

    #[test]
    fn version_check_warns_stale_when_loaded_is_older() {
        let (label, note) = warning(check_extension_version(Reported(5), Some(6)));
        assert_eq!(label, "running extension v5 is older than the installed v6");
        assert!(note.contains("log out/in to load it"), "{note}");
        // It can't see which files changed, so it names the case that needs no log-out.
        assert!(
            note.contains("not needed if only the settings window changed since v5"),
            "{note}"
        );
        // Pre-v5 extensions can't report: stale once a self-reporting one is installed.
        // More than the settings window changed since then, so the log-out is unconditional.
        let (label, note) = warning(check_extension_version(PreSelfReporting, Some(5)));
        assert_eq!(label, "running extension is older than the installed v5");
        assert!(note.contains("log out/in to load it"), "{note}");
        assert!(!note.contains("not needed"), "{note}");
    }

    #[test]
    fn version_check_names_a_newer_running_extension() {
        let (label, _) = warning(check_extension_version(Reported(7), Some(6)));
        assert_eq!(label, "running extension v7 is newer than the installed v6");
    }

    #[test]
    fn version_check_unavailable_is_neither_match_nor_stale() {
        for (loaded, installed) in [
            (Reported(5), None),
            (PreSelfReporting, None),
            (QueryFailed, None),
            // A failed query is not a pre-v5 extension.
            (QueryFailed, Some(5)),
            (PreSelfReporting, Some(4)),
        ] {
            let (label, note) = warning(check_extension_version(loaded, installed));
            assert_eq!(label, "extension version check unavailable");
            assert!(
                !note.contains("log out/in to load it"),
                "{loaded:?}/{installed:?}"
            );
        }
    }
}
