//! End-to-end: when does "already focused" from the extension drop the alert,
//! and does the alert still go out in time when the extension never answers?
//! Runs the real binary with stub `gdbus`, `tmux` and `notify-send` as the only
//! programs on PATH, so nothing reaches the desktop.

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_claude-focus");
const PAYLOAD: &str = r#"{"session_id":"50613d2b-7490","cwd":"/tmp","hook_event_name":"Notification","notification_type":"permission_prompt","message":"needs you"}"#;

/// The tmux side of a case: our pane, and the `list-clients` output (`None`
/// makes tmux fail).
struct Tmux {
    pane: Option<&'static str>,
    shown: Option<&'static str>,
}

/// `sh` writes the file, so no other test's fork can hold it open for writing:
/// running it would then fail with "Text file busy".
fn stub(dir: &Path, name: &str, body: &str) {
    let path = dir.join(name);
    let written = Command::new("sh")
        .args(["-c", r#"printf '#!/bin/sh\n%s\n' "$1" > "$0""#])
        .arg(&path)
        .arg(body)
        .status()
        .unwrap();
    assert!(written.success());
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn root_dir(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("cf-skip-{name}-{}", std::process::id()))
}

/// Send a permission prompt while the extension answers "already focused" to
/// everything; return whether the banner was sent.
fn alerts(name: &str, precise: bool, tmux: Option<Tmux>) -> bool {
    let sent = send_prompt(name, "echo '(true, true)'", precise, tmux);
    let _ = std::fs::remove_dir_all(root_dir(name));
    sent
}

/// Send a permission prompt with `gdbus` as the body of the stub `gdbus`;
/// return whether the banner was sent. Leaves `root_dir(name)` behind.
fn send_prompt(name: &str, gdbus: &str, precise: bool, tmux: Option<Tmux>) -> bool {
    let root = root_dir(name);
    let _ = std::fs::remove_dir_all(&root);
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(root.join("config/claude-focus")).unwrap();
    std::fs::write(
        root.join("config/claude-focus/config.toml"),
        "mode = \"both\"\nplay_sound = false\n",
    )
    .unwrap();

    let sent = root.join("sent");
    stub(&bin, "gdbus", gdbus);
    stub(&bin, "notify-send", &format!(": > '{}'", sent.display()));
    stub(
        &bin,
        "tmux",
        match tmux.as_ref().and_then(|t| t.shown) {
            Some(panes) => format!("printf '%s\\n' {panes}"),
            None => "exit 1".to_string(),
        }
        .as_str(),
    );

    let mut cmd = Command::new(BIN);
    cmd.env_clear()
        .env("HOME", &root)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_CURRENT_DESKTOP", "GNOME")
        .env("PATH", &bin)
        .stdin(Stdio::piped());
    if precise {
        cmd.env("CLAUDE_CODE_DISABLE_TERMINAL_TITLE", "1");
    }
    if let Some(t) = &tmux {
        cmd.env("TMUX", "/tmp/tmux-stub,1,0");
        if let Some(pane) = t.pane {
            cmd.env("TMUX_PANE", pane);
        }
    }
    let mut child = cmd.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(PAYLOAD.as_bytes()).unwrap();
    drop(stdin);
    assert!(child.wait().unwrap().success());

    // notify-send is fire-and-forget, so give it a moment to run.
    let deadline = Instant::now() + Duration::from_secs(1);
    while !sent.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    sent.exists()
}

#[test]
fn marker_match_drops_the_alert() {
    assert!(!alerts("marker", true, None));
}

#[test]
fn without_a_marker_the_answer_is_ignored() {
    // An extension older than v7, still loaded until the user logs out, says
    // "already focused" for a PID guess (#68).
    assert!(alerts("no-marker", false, None));
}

#[test]
fn in_tmux_the_alert_drops_only_while_our_pane_is_showing() {
    let case = |name, pane, shown| alerts(name, true, Some(Tmux { pane, shown }));
    assert!(!case("showing", Some("%3"), Some("%1 %3")));
    assert!(case("background", Some("%3"), Some("%1 %31")));
    assert!(case("tmux-fails", Some("%3"), None));
    assert!(case("no-pane", None, Some("%3")));
}

#[test]
fn a_hung_extension_delays_the_alert_by_about_a_second() {
    // The stub becomes a `sleep` that would outlast the limit; PATH holds only
    // the stubs, so it needs the full path.
    let pid_file = root_dir("hung").join("pid");
    let gdbus = format!("echo $$ > '{}'; exec /bin/sleep 8", pid_file.display());
    let start = Instant::now();
    let sent = send_prompt("hung", &gdbus, true, None);
    let took = start.elapsed();
    let pid = std::fs::read_to_string(&pid_file).expect("gdbus was called");
    let _ = std::fs::remove_dir_all(root_dir("hung"));

    assert!(took < Duration::from_secs(3), "the alert took {took:?}");
    assert!(sent, "the alert was lost");
    assert!(
        !Path::new("/proc").join(pid.trim()).exists(),
        "gdbus is still running"
    );
}
