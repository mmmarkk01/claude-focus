//! The focus abstraction: a backend-agnostic way to raise the window a Claude
//! session lives in. Phase 4 ships one real backend (the GNOME Shell extension);
//! Phase 5 adds X11 behind the same trait. Everything here that is pure is unit
//! tested; the subprocess-touching backend lives in `dbus.rs`.

use std::ffi::{c_char, c_int, CString, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// What `Focuser::focus` is asked to act on. `pid` is best-effort (gnome-terminal
/// shares one server PID across windows, so it is only a fallback); `session_marker`
/// is the precise per-window key embedded in the title by the SessionStart hook.
#[derive(Debug)]
pub struct FocusTarget {
    pub pid: Option<u32>,
    pub session_marker: Option<String>,
    pub duration_ms: u32,
}

/// The result of a focus attempt. Drives 4.3b notify-suppression.
#[derive(Debug, PartialEq, Eq)]
pub enum FocusOutcome {
    /// A window was found and raised/highlighted, or was already focused but
    /// only matched by a guess, so it may not be showing the session.
    Raised,
    /// The window showing the session, going by its title marker, was already
    /// focused (4.3a no-op'd it).
    AlreadyFocused,
    /// The backend ran but matched no window.
    NotFound,
    /// No usable backend, or the call failed/timed out.
    Unavailable,
}

pub trait Focuser {
    /// Synchronous, bounded. Returns the outcome so the caller can gate notify.
    fn focus(&self, target: &FocusTarget) -> FocusOutcome;
    /// Fire-and-forget: request focus without waiting for a result. Used in
    /// focus-only mode, where the outcome is not needed, to keep the fast path.
    fn focus_detached(&self, target: &FocusTarget);
}

/// Derive the per-window marker from a Claude `session_id`: the first 8 chars
/// wrapped as `[cf:<id8>]`. `None` for an empty id (then matching uses the PID
/// fallback). The bracketed form is what both the title and the matcher use, so
/// substring matching can't collide with bare hex elsewhere in a title. Control
/// characters are left out, because the title is set with an escape sequence.
pub fn session_marker(session_id: &str) -> Option<String> {
    let short: String = session_id
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(8)
        .collect();
    (!short.is_empty()).then(|| format!("[cf:{short}]"))
}

/// The marker to match a notification's window by: only when precise matching
/// is on, i.e. `CLAUDE_CODE_DISABLE_TERMINAL_TITLE=1` reaches the hook (Claude
/// Code passes the `env` from settings.json to hooks). Without it Claude's own
/// title replaces the SessionStart tag, so a marker would match nothing. With
/// no marker the extension matches by PID, which is always a guess and so never
/// suppresses the banner.
pub fn notification_marker(
    session_id: Option<&str>,
    disable_terminal_title: Option<&str>,
) -> Option<String> {
    if disable_terminal_title.map(str::trim) != Some("1") {
        return None;
    }
    session_id.and_then(session_marker)
}

/// Whether precise matching is on for the session that runs this hook.
pub fn precise_matching_on() -> bool {
    std::env::var("CLAUDE_CODE_DISABLE_TERMINAL_TITLE").is_ok_and(|v| v.trim() == "1")
}

/// Parse gdbus's textual reply for `HighlightBySession`, e.g. `"(true, false)"`,
/// into a `FocusOutcome`. Anything unexpected → `Unavailable` (never panics,
/// never false-suppresses).
pub fn parse_focus_outcome(stdout: &str) -> FocusOutcome {
    let inner = stdout.trim().trim_start_matches('(').trim_end_matches(')');
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    match (parts.first().copied(), parts.get(1).copied()) {
        (Some("true"), Some("true")) => FocusOutcome::AlreadyFocused,
        (Some("true"), Some("false")) => FocusOutcome::Raised,
        (Some("false"), Some(_)) => FocusOutcome::NotFound,
        _ => FocusOutcome::Unavailable,
    }
}

/// Parse gdbus's reply for the legacy `HighlightByPid`, e.g. `"(true,)"`. That
/// method can't tell whether the window was already focused, so a match is
/// `Raised` — it never suppresses the banner.
pub fn parse_legacy_outcome(stdout: &str) -> FocusOutcome {
    let inner = stdout.trim().trim_start_matches('(').trim_end_matches(')');
    match inner.trim_end_matches(',').trim() {
        "true" => FocusOutcome::Raised,
        "false" => FocusOutcome::NotFound,
        _ => FocusOutcome::Unavailable,
    }
}

/// Whether a failed gdbus call failed because the running extension has no
/// such method — i.e. it predates `HighlightBySession` (the Shell still runs
/// the old extension until the user logs out). GNOME Shell gives the same error
/// when the extension isn't loaded at all; retrying then fails too, but at once.
/// Other failures, such as a timeout, don't qualify.
pub fn is_unknown_method_error(stderr: &str) -> bool {
    stderr.contains(UNKNOWN_METHOD)
}

/// The D-Bus error name gdbus prints when the called method doesn't exist.
pub const UNKNOWN_METHOD: &str = "org.freedesktop.DBus.Error.UnknownMethod";

/// The desktop's name from `XDG_CURRENT_DESKTOP`, e.g. `ubuntu:GNOME`.
pub fn current_desktop() -> Option<String> {
    std::env::var("XDG_CURRENT_DESKTOP").ok()
}

/// Whether `current_desktop` is GNOME, the only desktop where we can raise a
/// window. GNOME-on-X11 works too (the extension is compositor-agnostic), so we
/// gate on the desktop, not the session type. The preflight in scripts/install.sh
/// has the same test, and also wants Wayland.
pub fn is_gnome(current_desktop: Option<&str>) -> bool {
    current_desktop.is_some_and(|d| d.to_ascii_lowercase().contains("gnome"))
}

/// Whether the GNOME Shell extension backend should be used: GNOME desktop AND
/// `gdbus` present. Non-GNOME or no gdbus → `NoopFocuser`, so the binary never even attempts
/// a gdbus call into the void (spec 4.1).
pub fn should_use_gnome_shell(current_desktop: Option<&str>, gdbus_present: bool) -> bool {
    gdbus_present && is_gnome(current_desktop)
}

/// 4.3b: suppress the banner+sound when the target window is already focused —
/// but never when `force` (the `test` subcommand), which must always alert.
pub fn focus_suppresses_notify(outcome: &FocusOutcome, force: bool) -> bool {
    !force && *outcome == FocusOutcome::AlreadyFocused
}

/// Fallback backend: no compositor integration available. Still lets the caller
/// notify; never spawns anything.
pub struct NoopFocuser;

impl Focuser for NoopFocuser {
    fn focus(&self, _target: &FocusTarget) -> FocusOutcome {
        FocusOutcome::Unavailable
    }
    fn focus_detached(&self, _target: &FocusTarget) {}
}

/// Whether `$PATH` has a file named `cmd` that we may run. A pure filesystem scan
/// (no subprocess), so it's cheap on the notification path, and lets
/// `detect_focuser` avoid even attempting a gdbus call when the tool isn't
/// installed (spec 4.1).
pub fn on_path(cmd: &str) -> bool {
    on_path_in(cmd, std::env::var_os("PATH").as_deref())
}

/// `on_path` for a given `$PATH`. Unset means the folders the release build
/// (static musl) then searches when it starts a program.
fn on_path_in(cmd: &str, path: Option<&OsStr>) -> bool {
    let path = path.unwrap_or_else(|| OsStr::new("/usr/local/bin:/bin:/usr/bin"));
    std::env::split_paths(path).any(|dir| {
        let file = dir.join(cmd);
        file.is_file() && may_execute(&file)
    })
}

/// Whether the system lets this user execute `path`. The permission bits alone
/// don't say: they can allow it to others only.
fn may_execute(path: &Path) -> bool {
    extern "C" {
        fn access(path: *const c_char, mode: c_int) -> c_int;
    }
    const X_OK: c_int = 1;
    // SAFETY: `access` only reads the NUL-terminated string, which outlives the call.
    CString::new(path.as_os_str().as_bytes())
        .is_ok_and(|p| unsafe { access(p.as_ptr(), X_OK) } == 0)
}

/// Pick a backend from the environment. GNOME desktop + gdbus → the Shell-
/// extension backend; anything else → `NoopFocuser` (so the binary never even
/// attempts a gdbus call into the void). X11/non-GNOME is Phase 5.
pub fn detect_focuser() -> Box<dyn Focuser> {
    if should_use_gnome_shell(current_desktop().as_deref(), on_path("gdbus")) {
        Box::new(crate::dbus::GnomeShellFocuser)
    } else {
        Box::new(NoopFocuser)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_takes_first_eight_chars() {
        assert_eq!(
            session_marker("50613d2b-7490-497a-965c-6992e1bc7d45").as_deref(),
            Some("[cf:50613d2b]")
        );
    }

    #[test]
    fn marker_none_for_empty_or_blank() {
        assert_eq!(session_marker(""), None);
        assert_eq!(session_marker("   "), None);
    }

    #[test]
    fn marker_has_no_control_characters() {
        assert_eq!(
            session_marker("a\u{1b}]\u{7}bc").as_deref(),
            Some("[cf:a]bc]")
        );
        assert_eq!(session_marker("\u{7}\u{1b}"), None);
    }

    #[test]
    fn marker_handles_short_ids() {
        assert_eq!(session_marker("abc").as_deref(), Some("[cf:abc]"));
    }

    #[test]
    fn notification_marker_only_with_precise_matching_on() {
        let id = Some("50613d2b-7490");
        assert_eq!(
            notification_marker(id, Some("1")).as_deref(),
            Some("[cf:50613d2b]")
        );
        assert_eq!(notification_marker(id, None), None);
        assert_eq!(notification_marker(id, Some("0")), None);
        assert_eq!(notification_marker(id, Some("")), None);
        assert_eq!(notification_marker(None, Some("1")), None);
    }

    #[test]
    fn parses_gdbus_tuple_into_outcome() {
        assert_eq!(parse_focus_outcome("(true, false)\n"), FocusOutcome::Raised);
        assert_eq!(
            parse_focus_outcome("(true, true)\n"),
            FocusOutcome::AlreadyFocused
        );
        assert_eq!(
            parse_focus_outcome("(false, false)\n"),
            FocusOutcome::NotFound
        );
        // The extension never returns found=false with already_focused=true, but
        // the wildcard arm must still classify it as NotFound (not Unavailable).
        assert_eq!(
            parse_focus_outcome("(false, true)\n"),
            FocusOutcome::NotFound
        );
    }

    #[test]
    fn malformed_gdbus_output_is_unavailable() {
        assert_eq!(parse_focus_outcome(""), FocusOutcome::Unavailable);
        assert_eq!(parse_focus_outcome("nonsense"), FocusOutcome::Unavailable);
        assert_eq!(parse_focus_outcome("(true)"), FocusOutcome::Unavailable);
    }

    #[test]
    fn parses_legacy_highlight_by_pid_reply() {
        assert_eq!(parse_legacy_outcome("(true,)\n"), FocusOutcome::Raised);
        assert_eq!(parse_legacy_outcome("(false,)\n"), FocusOutcome::NotFound);
        assert_eq!(parse_legacy_outcome(""), FocusOutcome::Unavailable);
        assert_eq!(
            parse_legacy_outcome("(true, true)"),
            FocusOutcome::Unavailable
        );
    }

    #[test]
    fn only_unknown_method_errors_trigger_the_legacy_retry() {
        assert!(is_unknown_method_error(
            "Error: GDBus.Error:org.freedesktop.DBus.Error.UnknownMethod: No such method 'HighlightBySession'\n"
        ));
        assert!(!is_unknown_method_error(
            "Error: GDBus.Error:org.freedesktop.DBus.Error.ServiceUnknown: The name is not activatable\n"
        ));
        assert!(!is_unknown_method_error("Error: Timeout was reached\n"));
        assert!(!is_unknown_method_error(""));
    }

    #[test]
    fn only_a_desktop_that_names_gnome_is_gnome() {
        for desktop in ["GNOME", "ubuntu:GNOME", "gnome"] {
            assert!(is_gnome(Some(desktop)), "{desktop}");
        }
        for desktop in [Some("KDE"), Some(""), None] {
            assert!(!is_gnome(desktop), "{desktop:?}");
        }
    }

    #[test]
    fn gnome_desktop_with_gdbus_selects_gnome_backend() {
        assert!(should_use_gnome_shell(Some("ubuntu:GNOME"), true));
        assert!(should_use_gnome_shell(Some("GNOME"), true));
    }

    #[test]
    fn no_gdbus_never_selects_gnome_backend() {
        // Spec 4.1: with gdbus absent, do NOT attempt a gdbus call.
        assert!(!should_use_gnome_shell(Some("ubuntu:GNOME"), false));
    }

    #[test]
    fn non_gnome_or_absent_desktop_does_not() {
        assert!(!should_use_gnome_shell(Some("KDE"), true));
        assert!(!should_use_gnome_shell(Some("XFCE"), true));
        assert!(!should_use_gnome_shell(None, true));
        assert!(!should_use_gnome_shell(Some(""), true));
    }

    #[test]
    fn path_lookup_wants_an_executable_file() {
        let root = Some(OsStr::new(env!("CARGO_MANIFEST_DIR")));
        assert!(on_path_in("scripts/install.sh", root));
        assert!(!on_path_in("Cargo.toml", root)); // not executable
        assert!(!on_path_in("src", root)); // a folder
        assert!(!on_path_in("no-such-program", root));
    }

    #[test]
    fn unset_path_searches_the_default_folders() {
        assert!(on_path_in("sh", None));
        assert!(!on_path_in("no-such-program", None));
    }

    #[test]
    fn empty_path_means_the_current_folder() {
        // Cargo runs unit tests from the package root.
        assert!(on_path_in("scripts/install.sh", Some(OsStr::new(""))));
        assert!(!on_path_in("sh", Some(OsStr::new(""))));
    }

    #[test]
    fn already_focused_suppresses_only_when_not_forced() {
        assert!(focus_suppresses_notify(
            &FocusOutcome::AlreadyFocused,
            false
        ));
        assert!(!focus_suppresses_notify(
            &FocusOutcome::AlreadyFocused,
            true
        )); // test/force
    }

    #[test]
    fn other_outcomes_never_suppress() {
        for o in [
            FocusOutcome::Raised,
            FocusOutcome::NotFound,
            FocusOutcome::Unavailable,
        ] {
            assert!(!focus_suppresses_notify(&o, false));
        }
    }

    #[test]
    fn noop_focuser_is_always_unavailable() {
        let t = FocusTarget {
            pid: Some(1),
            session_marker: None,
            duration_ms: 0,
        };
        assert_eq!(NoopFocuser.focus(&t), FocusOutcome::Unavailable);
        NoopFocuser.focus_detached(&t); // must not panic
    }
}
