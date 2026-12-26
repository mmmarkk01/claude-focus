//! What the debug log says about an alert, above all about what went wrong with
//! it. Runs the real binary with stubs as the only programs on PATH and no session
//! bus, so nothing reaches the desktop.
//!
//! Most run the process that the hook leaves behind to alert, so that they can
//! wait for its end.

mod common;

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const PROMPT: &str = r#"{"session_id":"50613d2b-7490","cwd":"/tmp","hook_event_name":"Notification","notification_type":"permission_prompt","message":"needs you"}"#;
const DAEMON_MISSING: &str = "org.freedesktop.Notifications was not provided";

/// An empty HOME inside target/ for one test in one run, removed afterwards.
struct Home(PathBuf);

impl Home {
    fn new(name: &str, config: &str) -> Self {
        let home = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("debug-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        for dir in ["bin", "run", ".config/claude-focus"] {
            std::fs::create_dir_all(home.join(dir)).unwrap();
        }
        std::fs::write(home.join(".config/claude-focus/config.toml"), config).unwrap();
        common::stub(&home.join("bin"), "gsettings", "echo true");
        let notify_send = format!("echo {DAEMON_MISSING} >&2; exit 1");
        common::stub(&home.join("bin"), "notify-send", &notify_send);
        Self(home)
    }

    /// The binary on a GNOME desktop, with the log on.
    fn claude_focus(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_claude-focus"));
        cmd.args(args)
            .env_clear()
            .env("HOME", &self.0)
            .env("XDG_RUNTIME_DIR", self.0.join("run"))
            .env("XDG_CURRENT_DESKTOP", "GNOME")
            .env("XDG_SESSION_TYPE", "wayland")
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/dev/null")
            .env("PATH", self.0.join("bin"))
            .env("CLAUDE_FOCUS_DEBUG", "1");
        cmd
    }

    fn log_file(&self) -> PathBuf {
        self.0.join(".local/state/claude-focus/debug.log")
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.log_file()).unwrap_or_default()
    }

    /// The log once it has `text`, which a process that is left behind writes.
    fn log_with(&self, text: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.log().contains(text) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let log = self.log();
        assert!(log.contains(text), "no {text:?} in:\n{log}");
        log
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Run `cmd` with `payload` as its input. Like the hook, it must exit well.
fn send(cmd: &mut Command, payload: &str) -> Output {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(payload.as_bytes()).unwrap();
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    out
}

#[test]
fn it_tells_what_became_of_an_alert() {
    let home = Home::new("alert", "play_sound = true\n");
    send(&mut home.claude_focus(&["alert-once-marked"]), PROMPT);
    let log = home.log_with(DAEMON_MISSING);
    for expected in [
        concat!(
            "claude-focus ",
            env!("CARGO_PKG_VERSION"),
            ": AlertOnceMarked { pid: None }"
        ),
        "alert for \"permission_prompt\" with Config {",
        "on desktop Some(\"GNOME\"), session type Some(\"wayland\")",
        "looking for the terminal: process ",
        "asking the GNOME extension failed: ",
        "session_marker: Some(\"[cf:50613d2b]\"), flash: Flash { duration_ms: 5000, width: 3, color: Color(65345) } }: Unavailable(\"the GNOME extension\")",
        "gsettings: show-banners is \"true\"",
        "started notify-send [",
        "can't start pw-play: No such file or directory",
        "no sound: none of the players could be started",
    ] {
        assert!(log.contains(expected), "no {expected:?} in:\n{log}");
    }
    assert!(!log.contains("needs you"), "{log}");
}

#[test]
fn it_follows_the_hook_into_the_process_that_alerts() {
    let home = Home::new("hook", "");
    send(&mut home.claude_focus(&[]), PROMPT);
    let log = home.log_with(DAEMON_MISSING);
    for expected in [
        ": hook event \"Notification\", notification type Some(\"permission_prompt\"), session Some(\"50613d2b-7490\")",
        "alert for \"permission_prompt\"",
    ] {
        assert!(log.contains(expected), "no {expected:?} in:\n{log}");
    }
}

#[test]
fn it_tells_why_there_is_no_alert() {
    for (name, config, reason) in [
        (
            "off",
            "enabled = false\n",
            "no alert: claude-focus is off\n",
        ),
        (
            "type",
            "notify_types = [\"idle_prompt\"]\n",
            "no alert: \"permission_prompt\" isn't in notify_types\n",
        ),
    ] {
        let home = Home::new(name, config);
        send(&mut home.claude_focus(&[]), PROMPT);
        let log = home.log();
        assert!(log.ends_with(reason), "no {reason:?} at the end of:\n{log}");
    }
}

#[test]
fn it_has_the_errors_that_the_hook_prints() {
    let home = Home::new("errors", "mode = \"loud\"\n");
    send(&mut home.claude_focus(&[]), "not json");
    send(&mut home.claude_focus(&[]), PROMPT);
    // The end of the process that the hook leaves behind.
    let log = home.log_with(DAEMON_MISSING);
    for expected in [
        "] claude-focus: expected ident at line 1 column 2\n",
        "] claude-focus: using the default settings: invalid config at ",
    ] {
        assert!(log.contains(expected), "no {expected:?} in:\n{log}");
    }
}

#[test]
fn a_prompt_that_was_not_alerted_for_is_not_said_to_be() {
    let home = Home::new(
        "dealt-with",
        "alert_delay_ms = 0\nquiet_hours = \"00:00-23:59\"\n",
    );
    common::stub(&home.0.join("bin"), "date", "echo 12:00");
    let request = PROMPT.replace("\"Notification\"", "\"PermissionRequest\"");
    send(&mut home.claude_focus(&[]), &request);
    home.log_with("no banner or sound: Do Not Disturb or quiet hours");
    send(&mut home.claude_focus(&[]), PROMPT);
    let log = home.log();
    let reason = "no alert: the prompt was dealt with when it opened\n";
    assert!(log.ends_with(reason), "no {reason:?} at the end of:\n{log}");
}

#[test]
fn the_extension_asking_for_the_list_is_not_in_it() {
    let home = Home::new("polls", "");
    for args in [&["list", "--json"][..], &["config", "get", "--json"]] {
        send(&mut home.claude_focus(args), "");
    }
    assert_eq!(home.log(), "");
}

#[test]
fn only_the_user_can_read_it() {
    let home = Home::new("private", "");
    send(&mut home.claude_focus(&["--version"]), "");
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&home.log_file()), 0o600);
    assert_eq!(mode(home.log_file().parent().unwrap()), 0o700);
}

#[test]
fn the_setting_turns_it_on_too() {
    let home = Home::new("setting", "debug_log = true\n");
    let mut cmd = home.claude_focus(&["alert-once-marked"]);
    send(cmd.env_remove("CLAUDE_FOCUS_DEBUG"), PROMPT);
    home.log_with("alert for \"permission_prompt\"");

    let json = send(&mut home.claude_focus(&["config", "get", "--json"]), "").stdout;
    let report: serde_json::Value = serde_json::from_slice(&json).unwrap();
    assert_eq!(report["config"]["debug_log"], true);
    assert_eq!(report["debug_log_path"], home.log_file().to_str().unwrap());
}

#[test]
fn there_is_none_unless_asked_for() {
    let home = Home::new("unset", "");
    let mut cmd = home.claude_focus(&["alert-once-marked"]);
    send(cmd.env_remove("CLAUDE_FOCUS_DEBUG"), PROMPT);
    assert!(!home.0.join(".local").exists());
}

#[test]
fn a_log_that_cannot_be_written_does_not_stop_the_alert() {
    let home = Home::new("unwritable", "");
    let sent = home.0.join("sent");
    let notify_send = format!(": > '{}'", sent.display());
    common::stub(&home.0.join("bin"), "notify-send", &notify_send);
    let mut cmd = home.claude_focus(&["alert-once-marked"]);
    let out = send(cmd.env("XDG_STATE_HOME", "/dev/null"), PROMPT);
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(
        error.starts_with(
            "claude-focus: no debug log: can't open /dev/null/claude-focus/debug.log: "
        ),
        "{error}"
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while !sent.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(sent.exists(), "the alert was lost");
}
