//! End-to-end: a permission prompt that stays open brings the alert after
//! `alert_delay_ms`, without waiting for Claude Code's Notification. And the hook
//! marks the window's title before anything looks for that mark. Runs the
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
/// How long after the hook started the window's title is looked at, at least.
const MARK_VISIBLE_AFTER: Duration = Duration::from_millis(400);
/// Claude Code writes its own title right after a permission prompt opens.
const AFTER_CLAUDES_TITLE: Duration = Duration::from_millis(100);

/// A Claude Code session with its own home and runtime directory.
struct Session(PathBuf, common::Calls);

impl Session {
    fn new(
        name: &str,
        answer: impl Fn() -> (bool, bool) + Send + Sync + 'static,
        more_config: &str,
    ) -> Self {
        let root = std::env::temp_dir().join(format!("cf-early-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let calls = common::with_extension(&root, answer);
        let s = Session(root, calls);
        for dir in ["bin", "run", "config/claude-focus"] {
            std::fs::create_dir_all(s.0.join(dir)).unwrap();
        }
        s.configure(&format!(
            "alert_delay_ms = {}\n{more_config}",
            DELAY.as_millis()
        ));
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
            .env("PATH", self.0.join("bin"));
        cmd
    }

    /// Send a hook event, given as the JSON after the fields they all have.
    /// Returns the window title it sets, once everything that holds the hook's
    /// output open is done, as Claude Code does.
    fn hook(&self, event: &str) -> Option<String> {
        self.hook_as(&mut self.command(), event)
    }

    fn hook_as(&self, cmd: &mut Command, event: &str) -> Option<String> {
        let mut child = cmd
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
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        if out.stdout.is_empty() {
            return None;
        }
        let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let osc = v["terminalSequence"].as_str().unwrap();
        let title = osc.strip_prefix("\u{1b}]2;").unwrap();
        Some(title.strip_suffix('\u{7}').unwrap().to_string())
    }

    /// Wait until the extension was asked for a window, and return the call.
    fn wait_for_call(&self) -> String {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(call) = self.1.list().pop() {
                return call;
            }
            assert!(Instant::now() < deadline, "the extension wasn't asked");
            std::thread::sleep(Duration::from_millis(5));
        }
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

const IDLE: &str = r#""hook_event_name":"Notification","notification_type":"idle_prompt""#;

#[test]
fn the_title_is_marked_once_claude_has_written_its_own() {
    let s = Session::new("title", RAISED, "");
    let start = Instant::now();
    let title = s.hook(&tool("PermissionRequest", "Edit"));
    assert!(start.elapsed() >= AFTER_CLAUDES_TITLE, "it didn't wait");
    assert_eq!(title.as_deref(), Some("claude · tmp [cf:50613d2b]"));
}

#[test]
fn the_marked_title_keeps_the_name_of_the_session() {
    let s = Session::new("name", RAISED, "");
    let transcript = s.0.join("transcript.jsonl");
    std::fs::write(
        &transcript,
        "{\"type\":\"ai-title\",\"aiTitle\":\"Fix login bug\",\"sessionId\":\"x\"}\n",
    )
    .unwrap();
    let path = format!(r#""transcript_path":"{}""#, transcript.display());
    for event in [&tool("PermissionRequest", "Edit"), IDLE] {
        let title = s.hook(&format!("{path},{event}"));
        assert_eq!(title.as_deref(), Some("✳ Fix login bug [cf:50613d2b]"));
    }
}

#[test]
fn the_window_is_looked_for_only_once_its_title_can_be_marked() {
    // Even with a shorter delay, though that alone decides without auto-focus.
    let no_delay = "alert_delay_ms = 0\n";
    let prompt = tool("PermissionRequest", "Edit");
    for (name, event) in [("wait-idle", IDLE), ("wait-prompt", &prompt)] {
        let s = Session::new(name, RAISED, "");
        s.configure(no_delay);
        let start = Instant::now();
        assert!(s.hook(event).is_some());
        s.wait_for_call();
        assert!(start.elapsed() >= MARK_VISIBLE_AFTER, "{name}");
        s.wait_for_banner();
    }
}

#[test]
fn looking_at_a_finished_session_drops_its_alert() {
    let s = Session::new("idle-looking", || (true, true), "");
    s.hook(IDLE);
    s.wait_for_call();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(s.banners(), 0);
}

#[test]
fn the_terminal_is_found_after_the_hook_has_exited() {
    let s = Session::new("pid", RAISED, "");
    // `sh` under the name of a terminal, which outlives the hook as a real one.
    let kitty = s.0.join("kitty");
    std::os::unix::fs::symlink("/bin/sh", &kitty).unwrap();
    let payload = s.0.join("payload");
    std::fs::write(
        &payload,
        format!(r#"{{"session_id":"50613d2b","cwd":"/tmp",{IDLE}}}"#),
    )
    .unwrap();
    let env = s.command();
    let mut terminal = Command::new(kitty)
        .args(["-c", "\"$0\" < \"$1\" > /dev/null; read x", BIN])
        .arg(payload)
        .env_clear()
        .envs(env.get_envs().filter_map(|(k, v)| Some((k, v?))))
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let call = s.wait_for_call();
    let pid = terminal.id();
    drop(terminal.stdin.take());
    terminal.wait().unwrap();
    assert_eq!(
        call,
        format!("HighlightBySession([cf:50613d2b], {pid}, 5000)")
    );
}

#[test]
fn the_title_is_left_alone_where_nothing_looks_at_it() {
    // Without auto-focus, only the list of waiting sessions goes to windows.
    let s = Session::new("title-notify", RAISED, "mode = \"notify-only\"\n");
    assert!(s.hook(&tool("PermissionRequest", "Edit")).is_some());
    assert_eq!(s.hook(IDLE), None);
    s.wait_for_banner();

    let s = Session::new("title-off", RAISED, "enabled = false\n");
    assert_eq!(s.hook(&tool("PermissionRequest", "Edit")), None);
    assert_eq!(s.hook(IDLE), None);

    let s = Session::new("title-kde", RAISED, "");
    let kde = |event: &str| s.hook_as(s.command().env("XDG_CURRENT_DESKTOP", "KDE"), event);
    assert_eq!(kde(&tool("PermissionRequest", "Edit")), None);
    assert_eq!(kde(IDLE), None);
    s.wait_for_banner();
}
