//! The commands and the hook when something about their surroundings is off:
//! nobody reads the output, an argument isn't text, there is no HOME, the config
//! can't be read, or something hangs. Hermetic: PATH holds nothing, or only stubs.

use std::ffi::OsStr;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::time::{Duration, Instant};

const PROMPT: &str = r#"{"session_id":"50613d2b-7490","cwd":"/tmp","hook_event_name":"Notification","notification_type":"permission_prompt","message":"needs you"}"#;
const SESSION_START: &str =
    r#"{"session_id":"50613d2b-7490","cwd":"/tmp/x","hook_event_name":"SessionStart"}"#;

/// An empty folder inside target/ for one test in one run, removed afterwards.
struct TestDir(PathBuf);

impl TestDir {
    fn new(name: &str) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("odd-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create test dir");
        Self(dir)
    }

    fn write_config(&self, contents: &[u8]) {
        let dir = self.0.join(".config/claude-focus");
        std::fs::create_dir_all(&dir).expect("create config dir");
        std::fs::write(dir.join("config.toml"), contents).expect("write config.toml");
    }

    /// The binary with this folder as its HOME and an empty PATH.
    fn claude_focus(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_claude-focus"));
        cmd.env_clear()
            .env("HOME", &self.0)
            .env("XDG_RUNTIME_DIR", &self.0) // or `list` cleans up the real session files
            .env("CLAUDE_FOCUS_RELEASES_API", "file:///nonexistent")
            .env("PATH", "")
            .stdin(Stdio::null());
        cmd
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The end of a pipe that nobody reads from.
fn closed_pipe() -> Stdio {
    let (reader, writer) = std::io::pipe().expect("make a pipe");
    drop(reader);
    writer.into()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// Start `cmd` as a hook that gets `payload`. Its input ends with the second.
fn start_hook(cmd: &mut Command, payload: &str) -> (Child, ChildStdin) {
    let mut child = cmd.stdin(Stdio::piped()).spawn().expect("spawn the hook");
    let mut stdin = child.stdin.take().expect("child stdin");
    stdin.write_all(payload.as_bytes()).expect("write payload");
    (child, stdin)
}

/// Run `cmd` as a hook that gets `payload`.
fn hook(cmd: &mut Command, payload: &str) -> Output {
    let (child, stdin) = start_hook(cmd, payload);
    drop(stdin);
    child.wait_with_output().expect("wait for the hook")
}

/// The exit code of a hook that something keeps from being done. It may take 4
/// seconds; there is some to spare for a busy computer.
fn exit_code_in_time(mut hook: Child) -> Option<i32> {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(12) {
        if let Some(status) = hook.try_wait().expect("wait for the hook") {
            return status.code();
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    hook.kill().expect("stop the hook");
    hook.wait().expect("wait for the hook");
    panic!("the hook holds up Claude Code");
}

#[test]
fn a_command_stops_quietly_when_nobody_reads_its_output() {
    let dir = TestDir::new("closed-stdout");
    for args in [
        &["list"][..],
        &["list", "--json"],
        &["config"],
        &["config", "get", "--json"],
        &["config", "path"],
        &["config", "set", "mode", "both"],
        &["config", "unset", "mode"],
        &["on"],
        &["update", "--check", "--json"],
        &["test", "idle_prompt"],
        &["--version"],
    ] {
        let out = dir
            .claude_focus()
            .args(args)
            .stdout(closed_pipe())
            .stderr(Stdio::piped())
            .output()
            .expect("run claude-focus");
        assert_eq!(out.status.code(), Some(0), "{args:?}: {}", stderr(&out));
        assert_eq!(stderr(&out), "", "{args:?}");
    }
    // This folder has no hooks. The exit code still says that something is wrong.
    for args in [&["doctor"][..], &["doctor", "--json"]] {
        let mut cmd = dir.claude_focus();
        cmd.args(args).stdout(closed_pipe()).stderr(Stdio::piped());
        let out = cmd.output().expect("run claude-focus");
        assert_eq!(out.status.code(), Some(1), "{args:?}: {}", stderr(&out));
        let message = stderr(&out);
        assert!(message.ends_with(" checks failed\n"), "{message}");
        assert_eq!(message.lines().count(), 1, "{message}");
    }
}

#[test]
fn a_command_does_its_work_even_if_nobody_reads_its_output() {
    let dir = TestDir::new("closed-stdout-set");
    let status = dir
        .claude_focus()
        .arg("off")
        .stdout(closed_pipe())
        .status()
        .expect("run claude-focus");
    assert!(status.success());
    let config = std::fs::read_to_string(dir.0.join(".config/claude-focus/config.toml"));
    assert!(config.expect("read config").contains("enabled = false"));
}

#[test]
fn a_failed_update_fails_even_if_nobody_reads_its_output() {
    let dir = TestDir::new("closed-stdout-update");
    // This is a source build, which `update` refuses without --force.
    let out = dir
        .claude_focus()
        .args(["update", "--json"])
        .stdout(closed_pipe())
        .stderr(Stdio::piped())
        .output()
        .expect("run claude-focus");
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("built from source"), "{out:?}");
}

#[test]
fn an_error_nobody_reads_still_fails_the_command() {
    let dir = TestDir::new("closed-stderr");
    let run = |args: &[&str]| {
        let mut cmd = dir.claude_focus();
        cmd.args(args).stdout(Stdio::null()).stderr(closed_pipe());
        cmd.status().expect("run claude-focus").code()
    };
    assert_eq!(run(&["config", "set", "mode", "loud"]), Some(1));
    assert_eq!(run(&["--help"]), Some(0));
}

#[test]
fn a_full_disk_is_an_error() {
    let dir = TestDir::new("full");
    let full = std::fs::File::create("/dev/full").expect("open /dev/full");
    let out = dir
        .claude_focus()
        .args(["config", "path"])
        .stdout(full)
        .stderr(Stdio::piped())
        .output()
        .expect("run claude-focus");
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).starts_with("claude-focus: can't write the output: "),
        "{}",
        stderr(&out)
    );
}

#[test]
fn the_hook_exits_zero_when_nobody_reads_its_output() {
    let dir = TestDir::new("hook-closed");
    for payload in [SESSION_START, PROMPT, "{ this is not json"] {
        let mut cmd = dir.claude_focus();
        let out = hook(cmd.stdout(closed_pipe()).stderr(closed_pipe()), payload);
        assert_eq!(out.status.code(), Some(0), "{payload}");
    }
}

#[test]
fn the_hook_exits_zero_when_its_input_never_ends() {
    let dir = TestDir::new("endless-stdin");
    let mut cmd = dir.claude_focus();
    cmd.env("CLAUDE_FOCUS_DEBUG", "1");
    let (child, stdin) = start_hook(&mut cmd, PROMPT);
    assert_eq!(exit_code_in_time(child), Some(0));
    drop(stdin); // only now
    let log = std::fs::read_to_string(dir.0.join(".local/state/claude-focus/debug.log"));
    let log = log.expect("read the log");
    assert!(log.ends_with("giving up: not done within 4s\n"), "{log}");
}

#[test]
fn the_hook_exits_zero_when_reading_a_file_hangs() {
    let dir = TestDir::new("hanging-file");
    dir.write_config(b"");
    // Nobody writes in this pipe, so opening it takes forever. The debug log is
    // the first to do that: it wants to know whether it's on.
    let config = dir.0.join(".config/claude-focus/config.toml");
    std::fs::remove_file(&config).expect("remove config.toml");
    rustix::fs::mknodat(
        rustix::fs::CWD,
        &config,
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
        0,
    )
    .expect("make a pipe at config.toml");
    let (child, stdin) = start_hook(&mut dir.claude_focus(), PROMPT);
    drop(stdin);
    assert_eq!(exit_code_in_time(child), Some(0));
}

#[test]
fn an_alert_comes_even_if_every_program_that_is_asked_hangs() {
    let dir = TestDir::new("hanging-programs");
    let bin = dir.0.join("bin");
    std::fs::create_dir_all(&bin).expect("create bin");
    let stub = |name: &str, script: &str| {
        let file = bin.join(name);
        std::fs::write(&file, format!("#!/bin/sh\n{script}\n")).expect("write stub");
        std::fs::set_permissions(&file, PermissionsExt::from_mode(0o755)).expect("chmod stub");
    };
    for name in ["gsettings", "date", "tmux"] {
        stub(name, "exec /bin/sleep 60");
    }
    stub("notify-send", ": > \"$HOME/alerted\"");
    dir.write_config(b"mode = \"notify-only\"\nquiet_hours = \"00:00-23:59\"\n");
    let (child, stdin) = start_hook(dir.claude_focus().env("PATH", &bin), PROMPT);
    drop(stdin);
    assert_eq!(exit_code_in_time(child), Some(0));
    // The hook doesn't wait for notify-send.
    let start = Instant::now();
    while !dir.0.join("alerted").exists() {
        assert!(start.elapsed() < Duration::from_secs(5), "no alert");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn the_hook_in_a_terminal_shows_the_help() {
    let dir = TestDir::new("terminal");
    // This end of a new terminal counts as one too, and has nothing to read.
    let terminal = std::fs::File::options()
        .read(true)
        .write(true)
        .open("/dev/ptmx")
        .expect("open a terminal");
    for args in [&[][..], &["hook"]] {
        let stdin = terminal.try_clone().expect("clone the terminal");
        let mut cmd = dir.claude_focus();
        let out = cmd.args(args).stdin(stdin).output().expect("run it");
        assert_eq!(out.status.code(), Some(0));
        assert!(stderr(&out).contains("\nUsage:\n"), "{}", stderr(&out));
        assert!(out.stdout.is_empty());
    }
}

#[test]
fn an_argument_that_is_not_utf8_is_a_normal_error() {
    let dir = TestDir::new("not-utf8");
    for args in [&["focus"][..], &["config", "set", "sound_file"], &[]] {
        let out = dir
            .claude_focus()
            .args(args)
            .arg(OsStr::from_bytes(b"/tmp/caf\xe9"))
            .output()
            .expect("run claude-focus");
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert_eq!(
            stderr(&out),
            "claude-focus: argument \"/tmp/caf\\xE9\" isn't valid UTF-8\n"
        );
    }
}

#[test]
fn without_a_home_folder_nothing_is_written_elsewhere() {
    let dir = TestDir::new("no-home");
    let run = |home: Option<&str>, args: &[&str]| {
        let mut cmd = dir.claude_focus();
        cmd.env_remove("HOME").args(args);
        if let Some(home) = home {
            cmd.env("HOME", home);
        }
        cmd.output().expect("run claude-focus")
    };
    for home in [None, Some("")] {
        for args in [&["off"][..], &["config", "path"], &["config"]] {
            let out = run(home, args);
            assert_eq!(out.status.code(), Some(1), "{args:?}");
            assert_eq!(
                stderr(&out),
                "claude-focus: can't find the config file: neither XDG_CONFIG_HOME nor HOME is set\n"
            );
        }
        let out = run(home, &["doctor"]);
        assert!(stderr(&out).ends_with(" checks failed\n"));
        let report = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(
            report.contains("[FAIL] config parses\n         fix: can't find the config file"),
            "{report}"
        );
        assert!(report.contains("HOME isn't set"), "{report}");
    }
}

#[test]
fn an_empty_xdg_folder_counts_as_none() {
    let dir = TestDir::new("empty-xdg");
    let mut cmd = dir.claude_focus();
    let out = cmd
        .env("XDG_CONFIG_HOME", "")
        .args(["config", "path"])
        .output()
        .expect("run it");
    let path = dir.0.join(".config/claude-focus/config.toml");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        format!("{}\n", path.display())
    );
}

#[test]
fn the_hook_uses_the_defaults_without_a_home_folder() {
    let dir = TestDir::new("hook-no-home");
    let mut cmd = dir.claude_focus();
    let out = hook(cmd.env_remove("HOME").stderr(Stdio::piped()), PROMPT);
    assert!(out.status.success());
    assert!(
        stderr(&out).starts_with("claude-focus: using the default settings: can't find"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn a_config_that_cannot_be_used_is_said_by_alerts_and_test() {
    let dir = TestDir::new("config-unusable");
    let path = dir.0.join(".config/claude-focus/config.toml");
    for (contents, reason) in [
        (
            &b"enabled = false # caf\xe9\n"[..],
            format!("can't read {}: ", path.display()),
        ),
        (
            &b"enabled = maybe\n"[..],
            format!("invalid config at {}: TOML parse error at", path.display()),
        ),
    ] {
        dir.write_config(contents);
        let expected = format!("claude-focus: using the default settings: {reason}");

        let mut cmd = dir.claude_focus();
        let alert = hook(cmd.stderr(Stdio::piped()), PROMPT);
        assert!(alert.status.success());
        assert!(stderr(&alert).starts_with(&expected), "{}", stderr(&alert));

        let mut cmd = dir.claude_focus();
        let test = cmd.args(["test", "idle_prompt"]).output().expect("run it");
        assert!(stderr(&test).starts_with(&expected), "{}", stderr(&test));
    }
}
