//! End-to-end: when does "already focused" from the extension drop the alert,
//! and does the alert still go out in time when the extension never answers?
//! And when do Do Not Disturb and quiet hours drop it? Runs the real binary with stub `gdbus`,
//! `gsettings`, `date`, `tmux` and `notify-send` as the only programs on PATH, so
//! nothing reaches the desktop.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_claude-focus");
const RAISED: &str = "echo '(true, false)'";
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
    let sent = send_prompt(name, "echo '(true, true)'", DND_OFF, precise, tmux);
    let _ = std::fs::remove_dir_all(root_dir(name));
    sent
}

/// Send a permission prompt with `gdbus` and `gsettings` as the bodies of those
/// stubs; return whether the banner was sent. Leaves `root_dir(name)` behind.
fn send_prompt(
    name: &str,
    gdbus: &str,
    gsettings: &str,
    precise: bool,
    tmux: Option<Tmux>,
) -> bool {
    let mut cmd = command(name, gdbus, gsettings);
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
    assert!(run(&mut cmd));
    banner_sent(name)
}

/// Send a permission prompt to `cmd`; return whether it exited well.
fn run(cmd: &mut Command) -> bool {
    let mut child = cmd.stdin(Stdio::piped()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(PAYLOAD.as_bytes()).unwrap();
    drop(stdin);
    child.wait().unwrap().success()
}

/// The binary, set to focus and notify, with a fresh `root_dir(name)` as its
/// HOME and the stubs as its PATH.
fn command(name: &str, gdbus: &str, gsettings: &str) -> Command {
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
    stub(&bin, "gsettings", gsettings);
    stub(&bin, "date", "echo 12:00");
    stub(&bin, "notify-send", &format!(": > '{}'", sent.display()));

    let mut cmd = Command::new(BIN);
    cmd.env_clear()
        .env("HOME", &root)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_CURRENT_DESKTOP", "GNOME")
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
    let start = Instant::now();
    let sent = send_prompt("hung", &hang("hung"), DND_OFF, true, None);
    let took = start.elapsed();

    assert!(took < Duration::from_secs(3), "the alert took {took:?}");
    assert!(sent, "the alert was lost");
    assert_hung_stub_was_stopped("hung");
}

#[test]
fn a_hung_do_not_disturb_check_delays_the_alert_by_about_a_second() {
    let start = Instant::now();
    let sent = send_prompt("dnd-hung", RAISED, &hang("dnd-hung"), true, None);
    let took = start.elapsed();

    assert!(took < Duration::from_secs(3), "the alert took {took:?}");
    assert!(sent, "the alert was lost");
    assert_hung_stub_was_stopped("dnd-hung");
}

#[test]
fn a_hung_tmux_does_not_hold_up_the_question_whether_our_pane_shows() {
    let name = "tmux-hung-pane";
    let mut hook = command(name, "echo '(true, true)'", DND_OFF);
    hook.env("CLAUDE_CODE_DISABLE_TERMINAL_TITLE", "1");
    assert_hung_tmux_delays_little(name, in_tmux(name, &["kitty"], &hook));
}

#[test]
fn a_hung_tmux_does_not_hold_up_the_search_for_the_terminal() {
    let name = "tmux-hung-server";
    let hook = command(name, RAISED, DND_OFF);
    assert_hung_tmux_delays_little(name, in_tmux(name, &["kitty", "tmux: server"], &hook));
}

/// Check that `cmd` still alerts in time with a tmux that never answers.
fn assert_hung_tmux_delays_little(name: &str, cmd: Command) {
    stub(&root_dir(name).join("bin"), "tmux", &hang(name));
    let start = Instant::now();
    let sent = run_hook(name, cmd);
    let took = start.elapsed();

    assert!(took < Duration::from_secs(5), "the alert took {took:?}");
    assert!(sent, "the alert was lost");
    assert_hung_stub_was_stopped(name);
}

/// Record session 50613d2b as waiting in pane %3 of a tmux server.
fn wait_in_tmux(root: &Path) {
    let sessions = root.join("run/claude-focus/sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    let session = serde_json::json!({"id": "50613d2b", "cwd": null, "pid": null,
        "pid_start": null, "tmux": {"socket": "/tmp/tmux-stub", "pane": "%3"},
        "precise": false, "prompted_at": null, "requests": [], "idle": true,
        "stopped_at": 1, "last_message": null});
    std::fs::write(sessions.join("50613d2b.json"), session.to_string()).unwrap();
}

#[test]
fn going_to_a_session_shows_its_tmux_pane() {
    let name = "tmux-show";
    let root = root_dir(name);
    let mut cmd = command(name, RAISED, DND_OFF);
    cmd.args(["focus", "50613d2b", "--target"])
        .env("XDG_RUNTIME_DIR", root.join("run"));
    wait_in_tmux(&root);
    let asked = root.join("asked");
    // What tmux is asked to do when its only client shows `session`.
    let mut commands = |session: &str| -> Vec<String> {
        let tmux = format!(
            "echo \"$*\" >> '{}'
            case \"$*\" in
                *display-message*) echo '$1';;
                *list-clients*) echo '{session} 10 1 /dev/pts/9';;
            esac",
            asked.display()
        );
        stub(&root.join("bin"), "tmux", &tmux);
        assert!(cmd.stdout(Stdio::null()).status().unwrap().success());
        let all = std::fs::read_to_string(&asked).unwrap();
        std::fs::remove_file(&asked).unwrap();
        let commands = all
            .lines()
            .map(|c| c.strip_prefix("-S /tmp/tmux-stub ").expect(c));
        let questions = ["display-message", "list-clients"];
        commands
            .filter(|c| !questions.iter().any(|q| c.starts_with(q)))
            .map(str::to_string)
            .collect()
    };
    let ours = commands("$1");
    let other = commands("$2");
    let _ = std::fs::remove_dir_all(root_dir(name));
    assert_eq!(ours, ["select-window -t %3", "select-pane -t %3"]);
    assert_eq!(other[0], "switch-client -c /dev/pts/9 -t $1");
    assert_eq!(other[1..], ours);
}

#[test]
fn a_hung_tmux_around_ours_is_asked_only_once() {
    let name = "tmux-around";
    let root = root_dir(name);
    let hook = command(name, RAISED, DND_OFF);
    let mut hook = in_tmux(name, &["tmux: server"], &hook);
    wait_in_tmux(&root);

    // The other tmux shows our session in two panes, until its input is closed.
    let mut around = Command::new(root.join("tmux: server"))
        .args([
            "-c",
            "sleep 60 & a=$!; sleep 60 & echo $a $!; read x; kill $a $!",
        ])
        .env("TMUX_PANE", "%9")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut panes = String::new();
    let mut stdout = BufReader::new(around.stdout.take().unwrap());
    stdout.read_line(&mut panes).unwrap();
    let client = |pid| format!("$1 10 {pid} c\\n");
    let clients: String = panes.split_whitespace().map(client).collect();
    let tmux = format!(
        "case \"$*\" in
            *' -t %9 '*) {};;
            'display-message -p -t %3 '*' ; list-clients -F '*)
                read -r _ _ _ server _ < /proc/$PPID/stat
                echo \"$server $(printf '$1\\n{clients}')\";;
            *display-message*) echo '$1';;
            *list-clients*) printf '{clients}';;
        esac",
        hang(name)
    );
    stub(&root.join("bin"), "tmux", &tmux);
    let times_asked = |cmd: &mut Command| {
        assert!(run(cmd));
        let pids = std::fs::read_to_string(root.join("pid")).unwrap_or_default();
        let _ = std::fs::remove_file(root.join("pid"));
        pids.lines().count()
    };
    let by_hook = times_asked(&mut hook);
    let by_focus = times_asked(
        Command::new(BIN)
            .args(["focus", "50613d2b", "--target"])
            .env_clear()
            .env("XDG_RUNTIME_DIR", root.join("run"))
            .env("PATH", root.join("bin"))
            .stdout(Stdio::null()),
    );
    drop(around.stdin.take());
    around.wait().unwrap();
    let _ = std::fs::remove_dir_all(root_dir(name));
    assert_eq!((by_hook, by_focus), (1, 1));
}

#[test]
fn in_tmux_a_terminal_that_shows_our_session_is_raised() {
    let name = "tmux-clients";
    let root = root_dir(name);
    let asked = root.join("asked");
    let gdbus = format!("echo \"$@\" > '{}'; {RAISED}", asked.display());
    let mut hook = command(name, &gdbus, DND_OFF);
    hook.env("CLAUDE_CODE_DISABLE_TERMINAL_TITLE", "1"); // so that it waits for gdbus
    wait_in_tmux(&root);

    // These wait until their input is closed.
    let mut terminals = ["foot", "xterm"].map(|terminal| {
        let mut cmd = Command::new(shell_named(name, terminal));
        cmd.args(["-c", "read x"]).stdin(Stdio::piped());
        cmd.spawn().unwrap()
    });
    let [ours, other] = [terminals[0].id(), terminals[1].id()];
    // The one used last shows another session. Process 1 has no terminal above
    // it, like a client over ssh.
    let elsewhere = format!("$2 30 {other} c\\n$1 20 1 b\\n");
    let here = format!("{elsewhere}$1 10 {ours} a\\n");

    // The PIDs that are found by the hook, and by `focus` outside tmux.
    let mut in_tmux = in_tmux(name, &["kitty", "tmux: server"], &hook);
    let mut found = |clients: &str| {
        let tmux = format!(
            "case \"$*\" in
                'display-message -p -t %3 '*' ; list-clients -F '*)
                    read -r _ _ _ server _ < /proc/$PPID/stat
                    echo \"$server $(printf '$1\\n{clients}')\";;
                *display-message*) echo '$1';;
                *list-clients*) printf '{clients}';;
            esac"
        );
        stub(&root.join("bin"), "tmux", &tmux);
        assert!(run(&mut in_tmux));
        let by_hook = std::fs::read_to_string(&asked).unwrap();
        let by_hook = by_hook.split_whitespace().rev().nth(1).unwrap().to_string();

        let mut focus = Command::new(BIN);
        focus
            .args(["focus", "50613d2b", "--target"])
            .env_clear()
            .env("XDG_RUNTIME_DIR", root.join("run"))
            .env("PATH", root.join("bin"));
        let out = focus.output().unwrap();
        let target: serde_json::Value =
            serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"));
        (by_hook, target["pid"].to_string())
    };
    let here = found(&here);
    let elsewhere = found(&elsewhere);

    for terminal in &mut terminals {
        drop(terminal.stdin.take());
        terminal.wait().unwrap();
    }
    let _ = std::fs::remove_dir_all(root_dir(name));
    let both = |pid: u32| (pid.to_string(), pid.to_string());
    assert_eq!(here, both(ours));
    assert_eq!(elsewhere, both(0)); // no window rather than the wrong one
}

/// The `hook` as if in tmux's pane %3, started by shells with the names in
/// `parents`, the last one directly. The first should be a terminal's name:
/// there the search for the terminal ends. It would otherwise go on to the
/// terminal, or the tmux server, that the tests are run in.
fn in_tmux(name: &str, parents: &[&str], hook: &Command) -> Command {
    let mut words = Vec::new();
    for parent in parents {
        words.push(shell_named(name, parent).into_os_string());
        words.extend(["-c", "\"$@\"; exit $?", "sh"].map(Into::into));
    }
    words.push(BIN.into());
    let mut cmd = Command::new(&words[0]);
    cmd.args(&words[1..])
        .env_clear()
        .envs(hook.get_envs().filter_map(|(k, v)| Some((k, v?))))
        .env("TMUX", "/tmp/tmux-stub,1,0")
        .env("TMUX_PANE", "%3");
    cmd
}

/// The path of a shell whose processes are called `process`.
fn shell_named(name: &str, process: &str) -> PathBuf {
    let path = root_dir(name).join(process);
    std::os::unix::fs::symlink("/bin/sh", &path).unwrap();
    path
}

#[test]
fn a_dropped_alert_leaves_no_do_not_disturb_check_behind() {
    // Answer only once the check runs, so that there is one to stop.
    let name = "dnd-left";
    let gdbus = format!(
        "while [ ! -s '{}' ]; do /bin/sleep 0.01; done; echo '(true, true)'",
        root_dir(name).join("pid").display()
    );
    assert!(!send_prompt(name, &gdbus, &hang(name), true, None));
    assert_hung_stub_was_stopped(name);
}

/// A stub body that adds its PID to `root_dir(name)/pid` and becomes a
/// `sleep` that would outlast any limit. PATH holds only the stubs, so it needs
/// the full path.
fn hang(name: &str) -> String {
    let pid_file = root_dir(name).join("pid");
    format!("echo $$ >> '{}'; exec /bin/sleep 8", pid_file.display())
}

/// Check that the `hang(name)` stub ran once and is gone, then clean up.
fn assert_hung_stub_was_stopped(name: &str) {
    let pids = std::fs::read_to_string(root_dir(name).join("pid")).expect("the stub was called");
    let _ = std::fs::remove_dir_all(root_dir(name));
    let pids: Vec<&str> = pids.lines().collect();
    let [pid] = pids[..] else {
        panic!("it was called {} times", pids.len()); // each call costs the time limit
    };
    assert!(
        !Path::new("/proc").join(pid).exists(),
        "it is still running"
    );
}

#[test]
fn do_not_disturb_drops_the_alert() {
    let alerts = |name, gsettings| {
        let sent = send_prompt(name, RAISED, gsettings, true, None);
        let _ = std::fs::remove_dir_all(root_dir(name));
        sent
    };
    assert!(!alerts("dnd-on", DND_ON));
    assert!(alerts("dnd-off", DND_OFF));
    assert!(alerts("dnd-fails", "exit 1"));
}

#[test]
fn do_not_disturb_drops_the_alert_even_if_the_extension_hangs() {
    let name = "dnd-focus-hung";
    let sent = send_prompt(name, &hang(name), DND_ON, true, None);
    assert!(!sent, "the answer about Do Not Disturb was lost");
    assert_hung_stub_was_stopped(name);
}

#[test]
fn do_not_disturb_is_checked_during_the_focus_call() {
    // The stub `gdbus` answers only once `gsettings` has started. If that never
    // happens, the binary kills it at its limit and `overlapped` stays absent.
    let root = root_dir("dnd-overlap");
    let (asked, overlapped) = (root.join("asked"), root.join("overlapped"));
    let gdbus = format!(
        "while [ ! -e '{}' ]; do /bin/sleep 0.01; done; : > '{}'; {RAISED}",
        asked.display(),
        overlapped.display()
    );
    let gsettings = format!(": > '{}'; {DND_ON}", asked.display());
    let sent = send_prompt("dnd-overlap", &gdbus, &gsettings, true, None);
    let ran_together = overlapped.exists();
    let _ = std::fs::remove_dir_all(&root);

    assert!(ran_together, "gsettings started after the focus call");
    assert!(!sent, "the answer was lost");
}

#[test]
fn a_single_test_notification_ignores_do_not_disturb_and_does_not_linger() {
    let start = Instant::now();
    let status = command("test-one", RAISED, DND_ON)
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
fn a_test_without_a_type_shows_all_four() {
    let name = "test-all";
    let mut cmd = command(name, RAISED, DND_OFF);
    let root = root_dir(name);
    std::fs::write(
        root.join("config/claude-focus/config.toml"),
        "notify_types = [\"idle_prompt\"]\nplay_sound = false\n",
    )
    .unwrap();
    let sent = root.join("all");
    let body = format!("echo x >> '{}'", sent.display());
    stub(&root.join("bin"), "notify-send", &body);
    let out = cmd.arg("test").output().unwrap();
    let count = || std::fs::read_to_string(&sent).map_or(0, |s| s.lines().count());
    let deadline = Instant::now() + Duration::from_secs(5);
    while count() < 4 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let count = count();
    let _ = std::fs::remove_dir_all(root_dir(name));
    assert_eq!(count, 4);
    let forced = "  (not in your notify_types — forcing anyway)";
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        format!(
            "→ firing permission_prompt{forced}\n→ firing idle_prompt\n\
             → firing elicitation_dialog{forced}\n→ firing auth_success{forced}\n"
        )
    );
}

#[test]
fn a_broken_config_still_alerts_but_one_that_says_off_does_not() {
    let alerts = |name: &str, config: &str| {
        let cmd = command(name, RAISED, DND_OFF);
        let file = root_dir(name).join("config/claude-focus/config.toml");
        std::fs::write(file, config).unwrap();
        let sent = run_hook(name, cmd);
        let _ = std::fs::remove_dir_all(root_dir(name));
        sent
    };
    assert!(alerts("config-broken", "enabled = maybe\n"));
    assert!(!alerts("config-off", "enabled = false\n"));
}

#[test]
fn quiet_hours_drop_the_alert_but_not_a_test_notification() {
    // The stub `date` says 12:00.
    let quiet = |name: &str| {
        let cmd = command(name, RAISED, DND_OFF);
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
