//! End-to-end smoke tests for the core "never block Claude Code — always exit 0"
//! contract (design ethos #3). Runs the real built binary the way Claude Code's
//! Notification hook does: pipe a JSON payload on stdin and assert a clean exit,
//! even for malformed or empty input.
//!
//! Hermetic by construction: HOME and XDG_CONFIG_HOME point at an empty dir (so
//! config is deterministic defaults, not the developer's real config) and PATH
//! is emptied so the fire-and-forget spawns (notify-send, gsettings, pw-play)
//! resolve to nothing, and the session bus is one that isn't there. The dispatch path is still exercised, but no
//! desktop banner or window-raise can fire during `cargo test`.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_claude-focus");

/// Run the binary in hook mode with `payload` on stdin; return whether it
/// exited 0.
fn exits_zero(payload: impl AsRef<[u8]>) -> bool {
    // An empty HOME so config resolution finds nothing and falls back to
    // defaults (deterministic, independent of the developer's real config). It
    // is only ever READ here — the hook never writes under HOME — so all tests
    // and runs can share it. It lives in Cargo's own folder inside target/, so
    // nothing is left behind in the system's temp directory.
    let home = Path::new(env!("CARGO_TARGET_TMPDIR")).join("smoke-home");
    std::fs::create_dir_all(&home).expect("create test HOME");
    // Where it keeps the list of waiting sessions; not in the developer's own.
    let runtime = Path::new(env!("CARGO_TARGET_TMPDIR")).join("smoke-runtime");
    std::fs::create_dir_all(&runtime).expect("create test XDG_RUNTIME_DIR");

    let mut child = Command::new(BIN)
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_RUNTIME_DIR", &runtime)
        .env_remove("CLAUDE_FOCUS_DEBUG")
        // Or it asks the developer's own desktop for the window.
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("SWAYSOCK")
        .env("PATH", "")
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/dev/null")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn claude-focus");

    child
        .stdin
        .take()
        .expect("child stdin")
        .write_all(payload.as_ref())
        .expect("write payload"); // ChildStdin drops here, closing the pipe

    child.wait().expect("wait for child").success()
}

const PROMPT: &str = r#"{"session_id":"s","cwd":"/tmp","hook_event_name":"Notification","notification_type":"permission_prompt","message":"needs you"}"#;

#[test]
fn every_notification_type_exits_zero() {
    for name in [
        "permission_prompt",
        "idle_prompt",
        "elicitation_dialog",
        "auth_success",
        "elicitation_url_dialog",
        "elicitation_complete",
        "elicitation_response",
        "brand_new",
        "",
    ] {
        assert!(
            exits_zero(PROMPT.replace("permission_prompt", name)),
            "{name:?}"
        );
    }
}

#[test]
fn every_event_exits_zero() {
    for event in [
        "SessionStart",
        "UserPromptSubmit",
        "PermissionRequest",
        "PostToolUse",
        "PostToolUseFailure",
        "PostToolBatch",
        "Stop",
        "SubagentStop",
        "Interrupt",
        "SessionEnd",
        "BrandNew",
    ] {
        let payload = format!(
            r#"{{"session_id":"every-event","cwd":"/tmp","hook_event_name":"{event}","tool_name":"Bash","tool_input":{{"command":"ls"}}}}"#
        );
        assert!(exits_zero(payload), "{event}");
    }
}

#[test]
fn json_that_is_cut_off_still_exits_zero() {
    for end in 1..PROMPT.len() {
        assert!(exits_zero(&PROMPT[..end]), "{}", &PROMPT[..end]);
    }
}

#[test]
fn json_with_something_else_in_it_still_exits_zero() {
    for payload in ["null", "[]", "42", "{}", r#"{"session_id":5}"#] {
        assert!(exits_zero(payload), "{payload}");
    }
    assert!(exits_zero(b"\xff\xfe"), "not UTF-8");
}

#[test]
fn malformed_json_still_exits_zero() {
    // Garbage input must never block Claude Code — still a clean exit.
    assert!(exits_zero("{ this is not json"));
}

#[test]
fn empty_stdin_still_exits_zero() {
    // Empty stdin fails JSON parsing and prints to stderr (silenced here), but
    // must still exit 0 — the hook never blocks Claude Code.
    assert!(exits_zero(""));
}
