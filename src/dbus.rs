use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::focus::{
    is_unknown_method_error, parse_focus_outcome, parse_legacy_outcome, FocusOutcome, FocusTarget,
    Focuser, UNKNOWN_METHOD,
};

/// The bus name we call. The extension runs inside GNOME Shell and shares its
/// connection, so its object answers under the Shell's own name. It also owns
/// `org.gnome.Shell.Extensions.FocusByPid`, but releases that name on every
/// screen lock, and whoever takes it could then answer "already focused" and
/// so silence our alerts.
pub(crate) const DEST: &str = "org.gnome.Shell";
pub(crate) const OBJECT_PATH: &str = "/org/gnome/Shell/Extensions/FocusByPid";
pub(crate) const IFACE: &str = "org.gnome.Shell.Extensions.FocusByPid";

/// How long `run_gdbus` lets one gdbus call take before killing it.
const CALL_LIMIT: Duration = Duration::from_secs(1);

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
    /// `--timeout 1` (whole seconds) bounds only the method call itself. gdbus
    /// introspects the object first, which can take 3 s more when the Shell
    /// hangs; `run_gdbus` has its own limit for that.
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

/// Run gdbus; `Ok(stdout)` on success, `Err(stderr)` otherwise. The `Err` is
/// empty when gdbus couldn't be started, or was killed at `CALL_LIMIT`.
fn run_gdbus(args: &[String]) -> Result<String, String> {
    let mut child = Command::new("gdbus")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| String::new())?;
    let deadline = Instant::now() + CALL_LIMIT;
    // Its few lines of output fit in the pipes, so it can exit before we read.
    while !matches!(child.try_wait(), Ok(Some(_))) {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(String::new());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    match child.wait_with_output() {
        Ok(o) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).into_owned()),
        Ok(o) => Err(String::from_utf8_lossy(&o.stderr).into_owned()),
        Err(_) => Err(String::new()),
    }
}

/// Shell-quote one word for `sh -c` (single quotes; `'` becomes `'\''`).
fn sh_quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// One `sh -c` line that runs the session call and, only if that fails with
/// UnknownMethod, the legacy one, matching `focus()`'s rule. Focus-only mode
/// thus keeps its fire-and-forget spawn and still works against an extension
/// that hasn't been reloaded, without a second call after, say, a timeout
/// (the Shell may still run the first call late, and both would act).
fn detached_script(session: &[String], legacy: Option<&[String]>) -> String {
    let cmd = |argv: &[String]| {
        let words: Vec<String> = argv.iter().map(|w| sh_quote(w)).collect();
        format!("gdbus {}", words.join(" "))
    };
    match legacy {
        Some(legacy) => format!(
            "err=$({} 2>&1 >/dev/null) || case \"$err\" in *{UNKNOWN_METHOD}*) {};; esac",
            cmd(session),
            cmd(legacy)
        ),
        None => cmd(session),
    }
}

impl Focuser for GnomeShellFocuser {
    fn focus(&self, target: &FocusTarget) -> FocusOutcome {
        // Synchronous, bounded: `run_gdbus` waits at most `CALL_LIMIT` per call.
        match run_gdbus(&Self::session_args(target)) {
            Ok(stdout) => parse_focus_outcome(&stdout),
            // Retry only when the method is missing; after a timeout, a retry
            // would just double the wait. A Shell without the extension also
            // says UnknownMethod; the retry then fails at once, harmlessly.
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

    /// Run `detached_script` with a fake `gdbus` whose first call fails with
    /// `first_err` (or succeeds when empty); returns the calls it got. The fake
    /// is a shell function: a script on PATH that another test's fork still
    /// holds open can't be run, and `sh` then moves on to the real gdbus.
    fn run_detached_with_fake_gdbus(first_err: &str) -> String {
        let fake = r#"
            gdbus() {
                echo "$*" >&3
                if [ "$1" = first ] && [ -n "$FIRST_ERR" ]; then echo "$FIRST_ERR" >&2; return 1; fi
            }
        "#;
        let script = detached_script(&["first".into()], Some(&["legacy".into()]));
        let out = Command::new("sh")
            .arg("-c")
            .arg(format!("exec 3>&1\n{fake}\n{script}"))
            .env("FIRST_ERR", first_err)
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    }

    #[test]
    fn detached_falls_back_on_unknown_method() {
        let calls = run_detached_with_fake_gdbus(
            "Error: GDBus.Error:org.freedesktop.DBus.Error.UnknownMethod: No such method",
        );
        assert_eq!(calls, "first\nlegacy\n");
    }

    #[test]
    fn detached_does_not_fall_back_on_other_failures() {
        assert_eq!(
            run_detached_with_fake_gdbus("Error: Timeout was reached"),
            "first\n"
        );
    }

    #[test]
    fn detached_does_not_fall_back_on_success() {
        assert_eq!(run_detached_with_fake_gdbus(""), "first\n");
    }

    #[test]
    fn detached_script_without_legacy_is_one_call() {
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
