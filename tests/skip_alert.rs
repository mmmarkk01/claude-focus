//! End-to-end: when does "already focused" from the extension drop the alert,
//! and does the alert still go out in time when the extension never answers?
//! And when do Do Not Disturb and quiet hours drop it? Runs the real binary
//! with a session bus of its own, and stub `gsettings`, `date`, `tmux` and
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
const ALREADY_FOCUSED: fn() -> (bool, bool) = || (true, true);
const DND_ON: &str = "echo false";
const DND_OFF: &str = "echo true";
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
    let cmd = command(name, DND_OFF);
    common::with_extension(&root_dir(name), ALREADY_FOCUSED);
    let sent = send_prompt(name, cmd, precise, tmux);
    let _ = std::fs::remove_dir_all(root_dir(name));
    sent
}

/// Send a permission prompt to `cmd`, from `command(name, …)`, with precise
/// matching on or off and maybe in tmux; return whether the banner was sent.
fn send_prompt(name: &str, mut cmd: Command, precise: bool, tmux: Option<Tmux>) -> bool {
    if precise {
        cmd.env("CLAUDE_CODE_DISABLE_TERMINAL_TITLE", "1");
    }
    if let Some(t) = &tmux {
        let body = match t.shown {
            Some(panes) => format!("printf '%s\\n' {panes}"),
            None => "exit 1".to_string(),
        };
        stub(&root_dir(name).join("bin"), "tmux", &body);
        cmd.env("TMUX", "/tmp/tmux-stub,1,0");
        if let Some(pane) = t.pane {
            cmd.env("TMUX_PANE", pane);
        }
    }
    run_hook(name, cmd)
}

/// Send a permission prompt to `cmd`, from `command(name, …)`; return whether
/// the banner was sent.
fn run_hook(name: &str, mut cmd: Command) -> bool {
    let mut child = cmd.stdin(Stdio::piped()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(PAYLOAD.as_bytes()).unwrap();
    drop(stdin);
    assert!(child.wait().unwrap().success());
    banner_sent(name)
}

/// The binary, set to focus and notify, with a fresh `root_dir(name)` as its
/// HOME, the stubs as its PATH, and `gsettings` as the body of that stub. Its
/// session bus is the one that `common` can start for that folder.
fn command(name: &str, gsettings: &str) -> Command {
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
    stub(&bin, "gsettings", gsettings);
    stub(&bin, "date", "echo 12:00");
    stub(&bin, "notify-send", &format!(": > '{}'", sent.display()));

    let mut cmd = Command::new(BIN);
    cmd.env_clear()
        .env("HOME", &root)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_CURRENT_DESKTOP", "GNOME")
        .env("DBUS_SESSION_BUS_ADDRESS", common::address(&root))
        .env("PATH", &bin);
    cmd
}

/// Whether the stub `notify-send` ran. It is fire-and-forget, so give it a
/// moment.
fn banner_sent(name: &str) -> bool {
    let sent = root_dir(name).join("sent");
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
    let cmd = command("hung", DND_OFF);
    common::with_extension(&root_dir("hung"), || {
        std::thread::sleep(Duration::from_secs(8));
        (true, true)
    });
    assert_alerts_in_time("hung", cmd, true);
}

#[test]
fn a_hung_bus_delays_the_alert_by_about_a_second() {
    let cmd = command("hung-bus", DND_OFF);
    let _bus = common::hung(&root_dir("hung-bus"));
    assert_alerts_in_time("hung-bus", cmd, true);
}

#[test]
fn without_a_marker_a_hung_bus_does_not_delay_the_alert() {
    let name = "hung-no-marker";
    let cmd = command(name, DND_OFF);
    let _bus = common::hung(&root_dir(name));
    let start = Instant::now();
    let watcher = std::thread::spawn(move || {
        assert!(banner_sent(name), "the alert was lost");
        start.elapsed()
    });
    assert_alerts_in_time(name, cmd, false);
    let sent_after = watcher.join().unwrap();
    assert!(
        sent_after < Duration::from_millis(800),
        "the alert took {sent_after:?}"
    );
}

#[test]
fn every_address_of_the_session_bus_is_tried() {
    let name = "address-list";
    let mut cmd = command(name, DND_OFF);
    let bus = common::address(&root_dir(name));
    cmd.env(
        "DBUS_SESSION_BUS_ADDRESS",
        format!("unix:path=/dev/null;{bus}"),
    );
    common::with_extension(&root_dir(name), ALREADY_FOCUSED);
    let sent = send_prompt(name, cmd, true, None);
    let _ = std::fs::remove_dir_all(root_dir(name));
    assert!(!sent, "the second address wasn't tried");
}

#[test]
fn no_session_bus_still_alerts() {
    for precise in [true, false] {
        let name = format!("no-bus-{precise}");
        assert_alerts_in_time(&name, command(&name, DND_OFF), precise);
    }
}

/// Check that a permission prompt to `cmd` alerts, and that the hook is done
/// within the limit on a focus call. Cleans up.
fn assert_alerts_in_time(name: &str, cmd: Command, precise: bool) {
    let start = Instant::now();
    let sent = send_prompt(name, cmd, precise, None);
    let took = start.elapsed();
    let _ = std::fs::remove_dir_all(root_dir(name));

    assert!(took < Duration::from_secs(3), "the hook took {took:?}");
    assert!(sent, "the alert was lost");
}

/// `cmd` started by a "terminal": `sh` under the name of one, which stays its
/// parent. Without a terminal there is no PID to focus by.
fn in_a_terminal(name: &str, cmd: &Command) -> Command {
    let kitty = root_dir(name).join("kitty");
    std::os::unix::fs::symlink("/bin/sh", &kitty).unwrap();
    let mut terminal = Command::new(kitty);
    terminal
        .args(["-c", "\"$0\"; exit $?"])
        .arg(cmd.get_program())
        .env_clear()
        .envs(cmd.get_envs().filter_map(|(k, v)| Some((k, v?))));
    terminal
}

#[test]
fn an_extension_without_highlight_by_session_is_asked_by_pid() {
    // With a marker the alert waits for the answer; without one it doesn't, but
    // the second call must still go out.
    for precise in [true, false] {
        let name = format!("old-extension-{precise}");
        let cmd = command(&name, DND_OFF);
        let calls = common::with_old_extension(&root_dir(&name));
        assert_alerts_in_time(&name, in_a_terminal(&name, &cmd), precise);
        let calls = calls.list();
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert!(calls[0].starts_with("HighlightByPid("), "{calls:?}");
    }
}

#[test]
fn an_extension_that_answers_is_asked_once() {
    for precise in [true, false] {
        let name = format!("asked-once-{precise}");
        let cmd = command(&name, DND_OFF);
        let calls = common::with_extension(&root_dir(&name), || (false, false));
        assert_alerts_in_time(&name, in_a_terminal(&name, &cmd), precise);
        let calls = calls.list();
        assert_eq!(calls.len(), 1, "{calls:?}");
        let marker = if precise { "[cf:50613d2b]" } else { "" };
        let expected = format!("HighlightBySession({marker}, ");
        assert!(calls[0].starts_with(&expected), "{calls:?}");
    }
}

#[test]
fn a_hung_do_not_disturb_check_delays_the_alert_by_about_a_second() {
    let cmd = command("dnd-hung", &hang("dnd-hung"));
    common::with_extension(&root_dir("dnd-hung"), RAISED);
    let start = Instant::now();
    let sent = send_prompt("dnd-hung", cmd, true, None);
    let took = start.elapsed();

    assert!(took < Duration::from_secs(3), "the alert took {took:?}");
    assert!(sent, "the alert was lost");
    assert_hung_stub_was_stopped("dnd-hung");
}

#[test]
fn a_dropped_alert_leaves_no_do_not_disturb_check_behind() {
    // Answer only once the check runs, so that there is one to stop.
    let name = "dnd-left";
    let cmd = command(name, &hang(name));
    let pid = root_dir(name).join("pid");
    common::with_extension(&root_dir(name), move || {
        while std::fs::read(&pid).map_or(true, |p| p.is_empty()) {
            std::thread::sleep(Duration::from_millis(10));
        }
        (true, true)
    });
    assert!(!send_prompt(name, cmd, true, None));
    assert_hung_stub_was_stopped(name);
}

/// A stub body that writes its PID to `root_dir(name)/pid` and becomes a
/// `sleep` that would outlast any limit. PATH holds only the stubs, so it needs
/// the full path.
fn hang(name: &str) -> String {
    let pid_file = root_dir(name).join("pid");
    format!("echo $$ > '{}'; exec /bin/sleep 8", pid_file.display())
}

/// Check that the `hang(name)` stub ran and is gone, then clean up.
fn assert_hung_stub_was_stopped(name: &str) {
    let pid = std::fs::read_to_string(root_dir(name).join("pid")).expect("the stub was called");
    let _ = std::fs::remove_dir_all(root_dir(name));
    assert!(
        !Path::new("/proc").join(pid.trim()).exists(),
        "it is still running"
    );
}

#[test]
fn do_not_disturb_drops_the_alert() {
    let alerts = |name, gsettings| {
        let cmd = command(name, gsettings);
        common::with_extension(&root_dir(name), RAISED);
        let sent = send_prompt(name, cmd, true, None);
        let _ = std::fs::remove_dir_all(root_dir(name));
        sent
    };
    assert!(!alerts("dnd-on", DND_ON));
    assert!(alerts("dnd-off", DND_OFF));
    assert!(alerts("dnd-fails", "exit 1"));
}

#[test]
fn do_not_disturb_is_checked_during_the_focus_call() {
    // The extension waits for `gsettings` to start, but for less than the binary
    // waits for the extension.
    let root = root_dir("dnd-overlap");
    let asked = root.join("asked");
    let cmd = command(
        "dnd-overlap",
        &format!(": > '{}'; {DND_ON}", asked.display()),
    );
    let overlapped = Arc::new(AtomicBool::new(false));
    let seen = overlapped.clone();
    common::with_extension(&root, move || {
        let deadline = Instant::now() + Duration::from_millis(900);
        while !asked.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        seen.store(asked.exists(), Ordering::SeqCst);
        RAISED()
    });
    let sent = send_prompt("dnd-overlap", cmd, true, None);
    let ran_together = overlapped.load(Ordering::SeqCst);
    let _ = std::fs::remove_dir_all(&root);

    assert!(ran_together, "gsettings started after the focus call");
    assert!(!sent, "the answer was lost");
}

#[test]
fn a_single_test_notification_ignores_do_not_disturb_and_does_not_linger() {
    let mut cmd = command("test-one", DND_ON);
    common::with_extension(&root_dir("test-one"), RAISED);
    let start = Instant::now();
    let status = cmd
        .args(["test", "idle_prompt"])
        .stdout(Stdio::null())
        .status()
        .unwrap();
    let took = start.elapsed();
    let sent = banner_sent("test-one");
    let _ = std::fs::remove_dir_all(root_dir("test-one"));

    assert!(status.success());
    assert!(sent, "the test alert was dropped");
    // The pause between notifications is 800 ms; one alone needs none.
    assert!(took < Duration::from_millis(800), "it took {took:?}");
}

#[test]
fn quiet_hours_drop_the_alert_but_not_a_test_notification() {
    // The stub `date` says 12:00.
    let quiet = |name: &str| {
        let cmd = command(name, DND_OFF);
        common::with_extension(&root_dir(name), RAISED);
        std::fs::write(
            root_dir(name).join("config/claude-focus/config.toml"),
            "mode = \"both\"\nplay_sound = false\nquiet_hours = \"11:00-13:00\"\n",
        )
        .unwrap();
        cmd
    };
    let hook_alerts = run_hook("quiet-hook", quiet("quiet-hook"));
    let _ = std::fs::remove_dir_all(root_dir("quiet-hook"));

    let status = quiet("quiet-test")
        .args(["test", "idle_prompt"])
        .stdout(Stdio::null())
        .status()
        .unwrap();
    let test_alerts = banner_sent("quiet-test");
    let _ = std::fs::remove_dir_all(root_dir("quiet-test"));

    assert!(!hook_alerts, "quiet hours didn't silence the hook");
    assert!(status.success());
    assert!(test_alerts, "the test alert was dropped");
}
