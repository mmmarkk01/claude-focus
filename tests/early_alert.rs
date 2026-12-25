//! End-to-end: a permission prompt that stays open brings the alert after
//! `alert_delay_ms`, without waiting for Claude Code's Notification. Runs the
//! real binary with a session bus of its own, and stub `gsettings` and
//! `notify-send` as the only programs on PATH, so nothing reaches the desktop.

mod common;

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_claude-focus");
/// What the extension answers: `(found, already_focused)`.
const RAISED: fn() -> (bool, bool) = || (true, false);
/// Long enough to answer a prompt within it, even on a busy machine.
const DELAY: Duration = Duration::from_millis(600);

/// A Claude Code session with its own home and runtime directory.
struct Session(PathBuf);

impl Session {
    fn new(
        name: &str,
        answer: impl Fn() -> (bool, bool) + Send + Sync + 'static,
        more_config: &str,
    ) -> Self {
        let root = std::env::temp_dir().join(format!("cf-early-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let s = Session(root);
        for dir in ["bin", "run", "config/claude-focus"] {
            std::fs::create_dir_all(s.0.join(dir)).unwrap();
        }
        s.configure(&format!(
            "alert_delay_ms = {}\n{more_config}",
            DELAY.as_millis()
        ));
        common::with_extension(&s.0, answer);
        s.stub("gsettings", "echo true");
        s.stub(
            "notify-send",
            &format!("echo sent >> '{}'", s.0.join("sent").display()),
        );
        s
    }

    fn configure(&self, toml: &str) {
        std::fs::write(self.0.join("config/claude-focus/config.toml"), toml).unwrap();
    }

    /// `sh` writes the file, so no other test's fork can hold it open for
    /// writing: running it would then fail with "Text file busy".
    fn stub(&self, name: &str, body: &str) {
        let path = self.0.join("bin").join(name);
        let written = Command::new("sh")
            .args(["-c", r#"printf '#!/bin/sh\n%s\n' "$1" > "$0""#])
            .arg(&path)
            .arg(body)
            .status()
            .unwrap();
        assert!(written.success());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(BIN);
        cmd.env_clear()
            .env("HOME", &self.0)
            .env("XDG_CONFIG_HOME", self.0.join("config"))
            .env("XDG_RUNTIME_DIR", self.0.join("run"))
            .env("XDG_CURRENT_DESKTOP", "GNOME")
            .env("DBUS_SESSION_BUS_ADDRESS", common::address(&self.0))
            .env("CLAUDE_CODE_DISABLE_TERMINAL_TITLE", "1")
            .env("PATH", self.0.join("bin"));
        cmd
    }

    /// Send a hook event, given as the JSON after the fields they all have.
    /// Returns once everything that holds the hook's output open is done, as
    /// Claude Code does.
    fn hook(&self, event: &str) {
        let mut child = self
            .command()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        write!(
            child.stdin.take().unwrap(),
            r#"{{"session_id":"50613d2b-7490","cwd":"/tmp",{event}}}"#
        )
        .unwrap();
        assert!(child.wait_with_output().unwrap().status.success());
    }

    fn ask(&self) {
        self.hook(&tool("PermissionRequest", "Edit"));
    }

    fn notify(&self) {
        self.hook(
            r#""hook_event_name":"Notification","notification_type":"permission_prompt","message":"Claude needs your permission""#,
        );
    }

    /// How many banners were sent.
    fn banners(&self) -> usize {
        std::fs::read_to_string(self.0.join("sent")).map_or(0, |s| s.lines().count())
    }

    /// Wait for the first banner.
    fn wait_for_banner(&self) {
        let deadline = Instant::now() + DELAY + Duration::from_secs(5);
        while self.banners() == 0 {
            assert!(Instant::now() < deadline, "no alert");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn listed(&self) -> bool {
        let out = self.command().args(["list", "--json"]).output().unwrap();
        let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        !v["sessions"].as_array().unwrap().is_empty()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn tool(event: &str, name: &str) -> String {
    format!(r#""hook_event_name":"{event}","tool_name":"{name}","tool_input":{{"file_path":"/x"}}"#)
}

/// Long enough for an alert that shouldn't come to have come.
fn wait_past_the_delay() {
    std::thread::sleep(DELAY + Duration::from_millis(500));
}

#[test]
fn an_open_prompt_alerts_after_the_delay_and_only_once() {
    let s = Session::new("open", RAISED, "");
    let start = Instant::now();
    s.ask();
    assert!(start.elapsed() < DELAY, "the hook waited for the delay");
    assert!(!s.listed());

    s.wait_for_banner();
    assert!(start.elapsed() >= DELAY, "it didn't wait");
    assert!(s.listed());

    s.notify();
    wait_past_the_delay();
    assert_eq!(s.banners(), 1, "Claude Code's Notification alerted again");

    // The next Notification is about something else.
    s.notify();
    wait_past_the_delay();
    assert_eq!(s.banners(), 2);
}

#[test]
fn a_prompt_answered_within_the_delay_brings_nothing() {
    let s = Session::new("answered", RAISED, "");
    s.ask();
    s.hook(&tool("PostToolUse", "Edit"));
    wait_past_the_delay();
    assert_eq!(s.banners(), 0);
    assert!(!s.listed());
}

#[test]
fn turning_it_off_within_the_delay_stops_the_alert() {
    let s = Session::new("off", RAISED, "");
    s.ask();
    s.configure("enabled = false\n");
    wait_past_the_delay();
    assert_eq!(s.banners(), 0);
}

#[test]
fn looking_at_the_prompt_drops_the_first_alert_but_not_the_one_after_leaving() {
    let looking = Arc::new(AtomicBool::new(true));
    let already_focused = looking.clone();
    let answer = move || (true, already_focused.load(Ordering::SeqCst));
    let s = Session::new("looking", answer, "");
    s.ask();
    wait_past_the_delay();
    assert_eq!(s.banners(), 0);
    assert!(s.listed());

    looking.store(false, Ordering::SeqCst);
    s.notify();
    s.wait_for_banner();
}

#[test]
fn a_type_that_is_not_wanted_is_listed_without_an_alert() {
    let s = Session::new("unwanted", RAISED, "notify_types = [\"idle_prompt\"]\n");
    s.ask();
    wait_past_the_delay();
    assert!(s.listed());
    s.notify();
    wait_past_the_delay();
    assert_eq!(s.banners(), 0);
}

#[test]
fn without_the_waiting_list_the_notification_alerts() {
    let s = Session::new("untracked", RAISED, "waiting_list = false\n");
    s.ask();
    wait_past_the_delay();
    assert_eq!(s.banners(), 0);
    assert!(!Path::new(&s.0.join("run/claude-focus")).exists());
    s.notify();
    s.wait_for_banner();
}
