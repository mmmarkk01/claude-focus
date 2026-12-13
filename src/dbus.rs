use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

use crate::focus::{
    is_unknown_method_error, parse_focus_outcome, parse_legacy_outcome, FocusOutcome, FocusTarget,
    Focuser,
};

const DEST: &str = "org.gnome.Shell.Extensions.FocusByPid";
const OBJECT_PATH: &str = "/org/gnome/Shell/Extensions/FocusByPid";
const IFACE: &str = "org.gnome.Shell.Extensions.FocusByPid";

/// Focus backend that drives the GNOME Shell extension over D-Bus (`gdbus`).
/// Works on GNOME under both Wayland and X11.
///
/// It calls `HighlightBySession`, and falls back to the older `HighlightByPid`
/// when the running extension doesn't have that method yet. That happens right
/// after an update: the new binary is live at once, but on Wayland the Shell
/// keeps running the old extension until the user logs out and back in.
pub struct GnomeShellFocuser;

impl GnomeShellFocuser {
    /// gdbus argv for `<method>(<args…>)` on the extension's object.
    /// `--timeout 1` bounds the D-Bus wait (whole seconds).
    fn call_args(method: &str, args: impl IntoIterator<Item = String>) -> Vec<String> {
        let mut argv: Vec<String> = [
            "call",
            "--session",
            "--timeout",
            "1",
            "--dest",
            DEST,
            "--object-path",
            OBJECT_PATH,
            "--method",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        argv.push(format!("{IFACE}.{method}"));
        argv.extend(args);
        argv
    }

    /// `HighlightBySession(marker, pid, duration_ms)`.
    fn session_args(target: &FocusTarget) -> Vec<String> {
        Self::call_args(
            "HighlightBySession",
            [
                target.session_marker.clone().unwrap_or_default(),
                target.pid.unwrap_or(0).to_string(),
                target.duration_ms.to_string(),
            ],
        )
    }

    /// `HighlightByPid(pid, duration_ms)`, for an extension older than
    /// `HighlightBySession`. `None` without a PID: that method can only match
    /// by PID, so there is nothing to ask it.
    fn legacy_args(target: &FocusTarget) -> Option<Vec<String>> {
        let pid = target.pid?;
        Some(Self::call_args(
            "HighlightByPid",
            [pid.to_string(), target.duration_ms.to_string()],
        ))
    }
}

/// Run gdbus to completion; `Ok(stdout)` on success, `Err(stderr)` otherwise
/// (an empty `Err` when gdbus couldn't be started at all).
fn run_gdbus(args: &[String]) -> Result<String, String> {
    match Command::new("gdbus")
        .args(args)
        .stdin(Stdio::null())
        .output()
    {
        Ok(o) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).into_owned()),
        Ok(o) => Err(String::from_utf8_lossy(&o.stderr).into_owned()),
        Err(_) => Err(String::new()),
    }
}

/// Shell-quote one word for `sh -c` (single quotes; `'` becomes `'\''`).
fn sh_quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// One `sh -c` line that runs the session call and, only if it fails, the
/// legacy one — so focus-only mode keeps its fire-and-forget spawn and still
/// works against an extension that hasn't been reloaded yet.
fn detached_script(session: &[String], legacy: Option<&[String]>) -> String {
    let cmd = |argv: &[String]| {
        let words: Vec<String> = argv.iter().map(|w| sh_quote(w)).collect();
        format!("gdbus {}", words.join(" "))
    };
    match legacy {
        Some(legacy) => format!("{} || {}", cmd(session), cmd(legacy)),
        None => cmd(session),
    }
}

impl Focuser for GnomeShellFocuser {
    fn focus(&self, target: &FocusTarget) -> FocusOutcome {
        // Synchronous, bounded: `.output()` waits, `--timeout 1` caps the wait.
        match run_gdbus(&Self::session_args(target)) {
            Ok(stdout) => parse_focus_outcome(&stdout),
            // Retry only when the method is missing; any other failure (no
            // extension, timeout) would fail again and just double the wait.
            Err(stderr) if is_unknown_method_error(&stderr) => {
                match Self::legacy_args(target).map(|a| run_gdbus(&a)) {
                    Some(Ok(stdout)) => parse_legacy_outcome(&stdout),
                    _ => FocusOutcome::Unavailable,
                }
            }
            Err(_) => FocusOutcome::Unavailable,
        }
    }

    fn focus_detached(&self, target: &FocusTarget) {
        let script = detached_script(
            &Self::session_args(target),
            Self::legacy_args(target).as_deref(),
        );
        let _ = Command::new("sh")
            .arg("-c")
            .arg(script)
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(marker: Option<&str>, pid: Option<u32>) -> FocusTarget {
        FocusTarget {
            pid,
            session_marker: marker.map(String::from),
            duration_ms: 3000,
        }
    }

    #[test]
    fn session_call_passes_marker_pid_and_duration() {
        let a = GnomeShellFocuser::session_args(&target(Some("[cf:abc]"), Some(42)));
        let i = a.iter().position(|w| w == "--method").unwrap();
        assert_eq!(
            &a[i + 1..],
            [
                "org.gnome.Shell.Extensions.FocusByPid.HighlightBySession",
                "[cf:abc]",
                "42",
                "3000"
            ]
        );
        assert!(a.windows(2).any(|w| w == ["--timeout", "1"]));
    }

    #[test]
    fn session_call_without_marker_or_pid_sends_empty_and_zero() {
        let a = GnomeShellFocuser::session_args(&target(None, None));
        assert_eq!(&a[a.len() - 3..], ["", "0", "3000"]);
    }

    #[test]
    fn legacy_call_is_highlight_by_pid() {
        let a = GnomeShellFocuser::legacy_args(&target(Some("[cf:abc]"), Some(42))).unwrap();
        let i = a.iter().position(|w| w == "--method").unwrap();
        assert_eq!(
            &a[i + 1..],
            [
                "org.gnome.Shell.Extensions.FocusByPid.HighlightByPid",
                "42",
                "3000"
            ]
        );
    }

    #[test]
    fn no_legacy_call_without_a_pid() {
        assert!(GnomeShellFocuser::legacy_args(&target(Some("[cf:abc]"), None)).is_none());
    }

    #[test]
    fn sh_quote_survives_single_quotes() {
        assert_eq!(sh_quote("a'b"), r"'a'\''b'");
        assert_eq!(sh_quote(""), "''");
    }

    #[test]
    fn detached_script_falls_back_only_on_failure() {
        let s = detached_script(&["x".into()], Some(&["y".into()]));
        assert_eq!(s, "gdbus 'x' || gdbus 'y'");
        assert_eq!(detached_script(&["x".into()], None), "gdbus 'x'");
    }

    #[test]
    fn detached_script_round_trips_through_sh() {
        // The quoted words must reach the program unchanged, whatever they hold.
        let words: Vec<String> = ["[cf:a'b]", "$HOME", "`id`", "a b"]
            .into_iter()
            .map(String::from)
            .collect();
        let script = detached_script(&words, None).replacen("gdbus", "printf '%s\\n'", 1);
        let out = Command::new("sh").arg("-c").arg(script).output().unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "[cf:a'b]\n$HOME\n`id`\na b\n"
        );
    }
}
