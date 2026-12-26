//! End-to-end: alerts that come right after another one only show a banner, but
//! never less than some sign. Runs the real binary with a session bus of its own,
//! and stubs as the only programs on PATH, so nothing reaches the desktop.
//!
//! Most run the process that the hook leaves behind to alert, so that they can
//! wait for its end.

mod common;

use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const RAISED: fn() -> (bool, bool) = || (true, false);
/// The interval of most tests: longer than any of them takes.
const LONG: &str = "alert_interval_ms = 600000\n";
const RAISE: &str = "RaiseSession([cf:50613d2b], 0, 5000, 3, 00ff41)";
const LOOK: &str = "IsSessionFocused([cf:50613d2b])";
/// What an extension from before `RaiseSession` is asked instead.
const OLD_RAISE: &str = "HighlightBySession([cf:50613d2b], 0, 5000)";

/// A home and runtime folder for one test, removed afterwards.
struct Desktop(PathBuf);

impl Desktop {
    fn new(name: &str, config: &str) -> Self {
        let root = std::env::temp_dir().join(format!("cf-burst-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let d = Self(root);
        for dir in ["bin", "run", "config/claude-focus"] {
            std::fs::create_dir_all(d.0.join(dir)).unwrap();
        }
        std::fs::write(
            d.0.join("config/claude-focus/config.toml"),
            format!("play_sound = true\n{config}"),
        )
        .unwrap();
        d.stub("gsettings", "echo true");
        for program in ["notify-send", "pw-play"] {
            let log = d.0.join(program);
            d.stub(program, &format!("echo x >> '{}'", log.display()));
        }
        d
    }

    fn stub(&self, name: &str, body: &str) {
        common::stub(&self.0.join("bin"), name, body);
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_claude-focus"));
        cmd.args(args)
            .env_clear()
            .env("HOME", &self.0)
            .env("XDG_CONFIG_HOME", self.0.join("config"))
            .env("XDG_RUNTIME_DIR", self.0.join("run"))
            .env("XDG_CURRENT_DESKTOP", "GNOME")
            .env("DBUS_SESSION_BUS_ADDRESS", common::address(&self.0))
            .env("PATH", self.0.join("bin"))
            .stdout(Stdio::null());
        cmd
    }

    /// Start the alert for a notification of type `kind` from `session`.
    fn start(&self, session: &str, kind: &str) -> Child {
        let mut child = self
            .command(&["alert-once-marked"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        write!(
            child.stdin.take().unwrap(),
            r#"{{"session_id":"{session}","cwd":"/tmp","hook_event_name":"Notification","notification_type":"{kind}"}}"#
        )
        .unwrap();
        child
    }

    /// Alert for a permission prompt.
    fn prompt(&self) {
        self.alert("permission_prompt");
    }

    fn alert(&self, kind: &str) {
        let status = self.start("50613d2b-7490", kind).wait().unwrap();
        assert!(status.success());
    }

    /// Check how many banners and sounds there were. These programs are left to
    /// run on their own, so wait until they have all been there.
    fn assert_sent(&self, banners: usize, sounds: usize) {
        let count = |program: &str| {
            std::fs::read_to_string(self.0.join(program)).map_or(0, |s| s.lines().count())
        };
        let counts = || (count("notify-send"), count("pw-play"));
        let deadline = Instant::now() + Duration::from_secs(5);
        while counts() != (banners, sounds) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(100)); // for one too many
        assert_eq!(counts(), (banners, sounds), "banners and sounds");
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn an_alert_right_after_another_is_only_a_banner() {
    let d = Desktop::new("banner", LONG);
    let calls = common::with_extension(&d.0, RAISED);
    d.prompt();
    d.prompt();
    d.prompt();
    d.assert_sent(3, 1);
    assert_eq!(calls.list(), [RAISE, LOOK, LOOK]);
}

#[test]
fn after_the_interval_an_alert_does_everything_again() {
    for (name, config) in [
        ("over", "alert_interval_ms = 100\n"),
        ("none", "alert_interval_ms = 0\n"),
    ] {
        let d = Desktop::new(name, config);
        let calls = common::with_extension(&d.0, RAISED);
        d.prompt();
        d.prompt(); // takes longer than the interval by itself
        d.assert_sent(2, 2);
        assert_eq!(calls.list(), [RAISE, RAISE], "{name}");
    }
}

#[test]
fn sessions_that_ask_at_the_same_time_raise_one_window() {
    let d = Desktop::new("together", LONG);
    let calls = common::with_extension(&d.0, RAISED);
    let alerts = ["1", "2", "3", "4"].map(|session| d.start(session, "permission_prompt"));
    for mut alert in alerts {
        assert!(alert.wait().unwrap().success());
    }
    d.assert_sent(4, 1);
    let calls = calls.list();
    let raised = calls.iter().filter(|c| c.starts_with("RaiseSession("));
    assert_eq!(raised.count(), 1, "{calls:?}");
}

#[test]
fn another_type_of_alert_is_not_held_back() {
    let d = Desktop::new("types", LONG);
    let calls = common::with_extension(&d.0, RAISED);
    d.alert("idle_prompt");
    d.prompt();
    d.assert_sent(2, 2);
    assert_eq!(calls.list(), [RAISE, RAISE]);
}

#[test]
fn looking_at_the_session_still_drops_the_alert() {
    let d = Desktop::new("looking", LONG);
    let looking = Arc::new(AtomicBool::new(false));
    let answer = looking.clone();
    let calls = common::with_extension(&d.0, move || (true, answer.load(Ordering::SeqCst)));
    d.prompt();
    looking.store(true, Ordering::SeqCst);
    d.prompt();
    d.assert_sent(1, 1);
    assert_eq!(calls.list(), [RAISE, LOOK]);
}

#[test]
fn a_dropped_alert_does_not_hold_back_the_next() {
    let d = Desktop::new("dropped", LONG);
    let looking = Arc::new(AtomicBool::new(true));
    let answer = looking.clone();
    let calls = common::with_extension(&d.0, move || (true, answer.load(Ordering::SeqCst)));
    d.prompt();
    looking.store(false, Ordering::SeqCst);
    d.prompt();
    d.assert_sent(1, 1);
    assert_eq!(calls.list(), [RAISE, RAISE]);
}

#[test]
fn where_no_banner_shows_the_window_is_still_raised() {
    // Do Not Disturb, and no program to show it with.
    for (name, notify_send) in [("dnd", true), ("no-program", false)] {
        let d = Desktop::new(name, LONG);
        let calls = common::with_extension(&d.0, RAISED);
        if notify_send {
            d.stub("gsettings", "echo false");
        } else {
            std::fs::remove_file(d.0.join("bin/notify-send")).unwrap();
        }
        d.prompt();
        d.prompt();
        d.assert_sent(0, usize::from(!notify_send));
        assert_eq!(calls.list(), [RAISE, LOOK, RAISE], "{name}");
    }

    let d = Desktop::new("focus-only", &format!("mode = \"focus-only\"\n{LONG}"));
    let calls = common::with_extension(&d.0, RAISED);
    d.prompt();
    d.prompt();
    d.assert_sent(0, 0);
    assert_eq!(calls.list(), [RAISE, RAISE]);
}

#[test]
fn an_extension_that_can_only_raise_still_drops_the_alert_while_looking() {
    // After an update, GNOME Shell runs the previous one until the next login.
    let d = Desktop::new("previous", LONG);
    let looking = Arc::new(AtomicBool::new(false));
    let answer = looking.clone();
    let calls =
        common::with_previous_extension(&d.0, move || (true, answer.load(Ordering::SeqCst)));
    d.prompt();
    d.prompt();
    d.assert_sent(2, 1);
    looking.store(true, Ordering::SeqCst);
    d.prompt();
    d.assert_sent(2, 1);
    assert_eq!(calls.list(), [OLD_RAISE; 3]);
}

#[test]
fn a_test_notification_always_does_everything() {
    let d = Desktop::new("test", LONG);
    let calls = common::with_extension(&d.0, RAISED);
    let test = || {
        let mut cmd = d.command(&["test", "permission_prompt"]);
        // As inside Claude Code. It's what the window is found by.
        cmd.env("CLAUDE_CODE_SESSION_ID", "50613d2b-7490");
        cmd.status().unwrap()
    };
    d.prompt();
    assert!(test().success());
    assert!(test().success());
    d.assert_sent(3, 3);
    assert_eq!(calls.list().len(), 3);

    // Nor does it hold back a real one.
    let d = Desktop::new("test-first", LONG);
    common::with_extension(&d.0, RAISED);
    let test = d.command(&["test", "permission_prompt"]).status().unwrap();
    assert!(test.success());
    d.prompt();
    d.assert_sent(2, 2);
}

#[test]
fn without_a_place_to_remember_every_alert_does_everything() {
    let d = Desktop::new("nowhere", LONG);
    let calls = common::with_extension(&d.0, RAISED);
    std::fs::remove_dir_all(d.0.join("run")).unwrap();
    d.prompt();
    d.prompt();
    d.assert_sent(2, 2);
    assert_eq!(calls.list(), [RAISE, RAISE]);
}
