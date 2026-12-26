//! What `claude-focus doctor` reports for a given setup. Runs the real binary
//! with a PATH that holds only stubs, so there is no `sh` to ask.

mod common;

use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// An empty folder inside target/ for one test in one run, removed afterwards.
struct TestDir(PathBuf);

impl TestDir {
    fn new(name: &str) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("doctor-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create test dir");
        Self(dir)
    }
}

impl std::ops::Deref for TestDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn stub(dir: &Path, name: &str, mode: u32) {
    std::fs::create_dir_all(dir).expect("create stub dir");
    let file = dir.join(name);
    std::fs::write(&file, "").expect("write stub");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).expect("chmod stub");
}

/// The binary with nothing in its environment but these, in a Wayland session.
/// `desktop` is `XDG_CURRENT_DESKTOP`; `None` leaves it unset.
fn run(home: &Path, path: &[&Path], desktop: Option<&str>, args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_claude-focus"));
    cmd.args(args)
        .env_clear()
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_DATA_DIRS", home.join("usr/share")) // or it finds an installed package
        .env("XDG_RUNTIME_DIR", home) // or `list` cleans up the real session files
        .env("DBUS_SESSION_BUS_ADDRESS", common::address(home))
        .env("WAYLAND_DISPLAY", "wayland-0")
        .env("PATH", std::env::join_paths(path).expect("join PATH"));
    if let Some(d) = desktop {
        cmd.env("XDG_CURRENT_DESKTOP", d);
    }
    cmd.output().expect("run claude-focus")
}

/// What it prints then.
fn claude_focus(home: &Path, path: &[&Path], desktop: Option<&str>, args: &[&str]) -> String {
    let out = run(home, path, desktop, args);
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// All that doctor prints on GNOME with `home` as the whole PATH.
fn doctor(home: &Path) -> String {
    claude_focus(home, &[home], Some("GNOME"), &["doctor"])
}

/// The rows whose label contains `label`, each with the note below it.
fn rows(stdout: &str, label: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut lines = stdout.lines().peekable();
    while let Some(row) = lines.next() {
        if !row.starts_with("  [") || !row.contains(label) {
            continue;
        }
        let mut text = row.trim().to_string();
        while let Some(note) = lines.next_if(|l| l.starts_with("    ")) {
            text = format!("{text} | {}", note.trim());
        }
        found.push(text);
    }
    found
}

fn config_path(home: &Path) -> PathBuf {
    let dir = home.join(".config/claude-focus");
    std::fs::create_dir_all(&dir).expect("create config dir");
    dir.join("config.toml")
}

fn write_config(home: &Path, text: &str) {
    std::fs::write(config_path(home), text).expect("write config.toml");
}

fn write_claude_settings(home: &Path, text: &str) {
    std::fs::create_dir_all(home.join(".claude")).expect("create .claude");
    std::fs::write(home.join(".claude/settings.json"), text).expect("write settings.json");
}

/// Doctor's "notify-send on PATH" line with `path` as the PATH.
fn notify_send_line(home: &Path, path: &[&Path]) -> String {
    let out = claude_focus(home, path, Some("GNOME"), &["doctor"]);
    let found = rows(&out, "notify-send on PATH");
    let row = found.first().expect("doctor reports notify-send");
    row.split(" | ").next().unwrap_or_default().to_string()
}

#[test]
fn finds_a_program_without_a_shell() {
    let dir = TestDir::new("found");
    stub(&dir, "notify-send", 0o755);
    assert_eq!(
        notify_send_line(&dir, &[&dir]),
        "[PASS] notify-send on PATH"
    );
}

#[test]
fn reports_a_missing_program() {
    let dir = TestDir::new("missing");
    assert_eq!(
        notify_send_line(&dir, &[&dir]),
        "[FAIL] notify-send on PATH"
    );
}

#[test]
fn a_file_that_cannot_be_run_does_not_count() {
    let dir = TestDir::new("not-executable");
    stub(&dir, "notify-send", 0o644);
    assert_eq!(
        notify_send_line(&dir, &[&dir]),
        "[FAIL] notify-send on PATH"
    );
}

#[test]
fn a_file_only_others_may_run_does_not_count() {
    let dir = TestDir::new("others-only");
    stub(&dir, "notify-send", 0o610); // the group may run it, we (the owner) may not

    // With its usual capabilities root may run a file as soon as anyone may, so
    // there is nothing to check. Without them the owner bits count for root too;
    // skipping is right either way. We own the stub, so its owner says who we are.
    let owner = std::fs::metadata(dir.join("notify-send"))
        .expect("stat stub")
        .uid();
    if owner == 0 {
        return;
    }
    assert_eq!(
        notify_send_line(&dir, &[&dir]),
        "[FAIL] notify-send on PATH"
    );
}

#[test]
fn looks_past_a_file_that_cannot_be_run() {
    let dir = TestDir::new("later-folder");
    let (first, second) = (dir.join("first"), dir.join("second"));
    stub(&first, "notify-send", 0o644);
    stub(&second, "notify-send", 0o755);
    assert_eq!(
        notify_send_line(&dir, &[&first, &second]),
        "[PASS] notify-send on PATH"
    );
}

#[test]
fn a_config_that_cannot_be_read_fails_with_the_read_error() {
    let dir = TestDir::new("config-unreadable");
    // A folder in its place can't be read by anyone, root included.
    let config = config_path(&dir);
    std::fs::create_dir(&config).expect("create folder at config.toml");
    let found = rows(&doctor(&dir), "config parses");
    assert_eq!(found.len(), 1, "{found:?}");
    let expected = format!(
        "[FAIL] config parses | fix: can't read {}: ",
        config.display()
    );
    assert!(found[0].starts_with(&expected), "{found:?}");
    assert!(found[0].contains("Is a directory"), "{found:?}");
}

#[test]
fn no_config_yet_passes() {
    let dir = TestDir::new("config-none");
    assert_eq!(
        rows(&doctor(&dir), "config parses"),
        ["[PASS] config parses (none yet — defaults in use)"]
    );
}

#[test]
fn a_config_mistake_shows_its_reason_and_the_line() {
    let dir = TestDir::new("config-mistake");
    write_config(&dir, "# my config\nmode = \"loud\"\n");
    let expected = "claude-focus doctor

  [FAIL] config parses
         fix: fix the TOML error: TOML parse error at line 2, column 8: unknown variant `loud`, expected one of `both`, `focus-only`, `notify-only`
  |
2 | mode = \"loud\"
  |        ^^^^^^
";
    let out = doctor(&dir);
    assert!(out.starts_with(expected), "{out}");
}

/// The same file is what tests/extension/cliOutput.test.mjs gives the settings
/// window's reader.
#[test]
fn the_report_can_be_had_as_json() {
    let dir = TestDir::new("json");
    write_config(&dir, "# my config\nmode = \"loud\"\n");
    let out = run(&dir, &[&dir], None, &["doctor", "--json"]);
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).expect("doctor's JSON");
    let expected = include_str!("extension/doctor.json");
    let expected: serde_json::Value = serde_json::from_str(expected).expect("the file's JSON");
    assert_eq!(report, expected, "{report:#}");
}

#[test]
fn a_failed_check_shows_in_the_exit_code_but_a_warning_does_not() {
    let dir = TestDir::new("exit-code");
    stub(&dir, "notify-send", 0o755);
    write_hooks(&dir);
    let result = |config: &str, args: &[&str]| {
        write_config(&dir, config);
        let out = run(&dir, &[&dir], None, args);
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        (out.status.code(), stderr)
    };
    for args in [&["doctor"][..], &["doctor", "--json"]] {
        // Auto-focus doesn't work here, and alerts are off.
        let fine = (Some(0), String::new());
        assert_eq!(result("enabled = false\n", args), fine, "{args:?}");
        let message = "claude-focus: 1 of 9 checks failed\n".to_string();
        let config = "play_sound = true\nsound_file = \"/dev/null\"\n";
        assert_eq!(result(config, args), (Some(1), message), "{args:?}");
    }
}

#[test]
fn a_broken_settings_json_is_the_only_thing_said_about_hooks() {
    let dir = TestDir::new("settings-broken");
    write_claude_settings(&dir, "{\"hooks\": {");
    let out = doctor(&dir);
    let found = rows(&out, "settings.json parses");
    assert_eq!(found.len(), 1, "{out}");
    let expected = format!(
        "[FAIL] settings.json parses | fix: {}/.claude/settings.json is not valid JSON: ",
        dir.display()
    );
    assert!(found[0].starts_with(&expected), "{found:?}");
    assert_eq!(rows(&out, "hook"), [""; 0], "{out}");
}

#[test]
fn a_settings_json_that_cannot_be_read_does_not_count_as_a_missing_hook() {
    let dir = TestDir::new("settings-unreadable");
    // A folder in its place can't be read by anyone, root included.
    let settings = dir.join(".claude/settings.json");
    std::fs::create_dir_all(&settings).expect("create folder at settings.json");
    let out = doctor(&dir);
    let found = rows(&out, "settings.json parses");
    assert_eq!(found.len(), 1, "{out}");
    let expected = format!(
        "[FAIL] settings.json parses | fix: can't read {}: Is a directory",
        settings.display()
    );
    assert!(found[0].starts_with(&expected), "{found:?}");
    assert_eq!(rows(&out, "hook"), [""; 0], "{out}");
}

#[test]
fn no_settings_json_means_the_hook_is_missing() {
    let dir = TestDir::new("settings-none");
    let out = doctor(&dir);
    assert_eq!(
        rows(&out, "hook"),
        ["[FAIL] Notification hook registered | fix: claude-focus setup"]
    );
    assert_eq!(rows(&out, "settings.json"), [""; 0]);
    assert!(!list_says_hooks_are_ok(&dir));
}

/// Whether `list` finds all hooks it needs. If not, the menu of waiting
/// sessions says that the setup is incomplete.
fn list_says_hooks_are_ok(home: &Path) -> bool {
    let out = claude_focus(home, &[home], None, &["list", "--json"]);
    let list: serde_json::Value = serde_json::from_str(&out).expect("list prints JSON");
    list["hooks_ok"].as_bool().expect("hooks_ok is a bool")
}

#[test]
fn each_hook_is_checked_on_its_own() {
    let dir = TestDir::new("settings-one-hook");
    let settings = serde_json::json!({"hooks": {"Notification": [{"hooks": [{
        "type": "command",
        "command": format!("{}/.local/bin/claude-focus", dir.display())}]}]}});
    write_claude_settings(&dir, &settings.to_string());
    write_config(&dir, "waiting_list = false\n");
    // The hooks for the list aren't needed then.
    assert_eq!(
        rows(&doctor(&dir), "hook"),
        [
            "[PASS] Notification hook registered",
            "[FAIL] SessionStart hook registered (title tagging) | fix: claude-focus setup",
        ]
    );
    assert!(!list_says_hooks_are_ok(&dir));
}

/// Register all hooks.
fn write_hooks(home: &Path) {
    let entry = serde_json::json!([{"hooks": [{"type": "command",
        "command": format!("{}/.local/bin/claude-focus", home.display())}]}]);
    let events = [
        "Notification",
        "SessionStart",
        "UserPromptSubmit",
        "PermissionRequest",
    ];
    let more = ["PostToolUse", "PostToolUseFailure", "PostToolBatch", "Stop"];
    let rest = ["SubagentStop", "Interrupt", "SessionEnd"];
    let hooks: serde_json::Map<String, serde_json::Value> = [&events[..], &more, &rest]
        .concat()
        .into_iter()
        .map(|event| (event.to_string(), entry.clone()))
        .collect();
    let settings = serde_json::json!({"hooks": hooks});
    write_claude_settings(home, &settings.to_string());
}

#[test]
fn registered_hooks_are_found() {
    let dir = TestDir::new("settings-full");
    write_hooks(&dir);
    let out = doctor(&dir);
    assert_eq!(
        rows(&out, "hook"),
        [
            "[PASS] Notification hook registered",
            "[PASS] SessionStart hook registered (title tagging)",
            "[PASS] hooks for the list of waiting sessions registered",
        ]
    );
    assert!(list_says_hooks_are_ok(&dir));
}

#[test]
fn missing_hooks_are_still_reported_when_settings_json_parses() {
    let dir = TestDir::new("settings-empty");
    write_claude_settings(&dir, "{}");
    let found = rows(&doctor(&dir), "hooks for the list of waiting sessions");
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].starts_with("[WARN]"), "{found:?}");
    assert!(found[0].contains("missing "), "{found:?}");
}

#[test]
fn list_does_not_call_the_hooks_fine_when_settings_json_is_broken() {
    let dir = TestDir::new("settings-broken-list");
    write_claude_settings(&dir, "{\"hooks\": {");
    let out = claude_focus(&dir, &[&dir], Some("GNOME"), &["list", "--json"]);
    assert!(out.contains("\"hooks_ok\":false"), "{out}");
    let sessions = format!("\"dir\":\"{}/", dir.display());
    assert!(out.contains(&sessions), "not in the test's folder: {out}");
}

#[test]
fn a_missing_sound_player_only_fails_while_sound_is_on() {
    let dir = TestDir::new("player-missing");
    write_config(&dir, "play_sound = false\n");
    assert_eq!(rows(&doctor(&dir), "sound player"), [""; 0]);

    write_config(&dir, "play_sound = true\n");
    let found = rows(&doctor(&dir), "sound player");
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with("[FAIL] sound player on PATH"),
        "{found:?}"
    );
}

#[test]
fn an_installed_sound_player_is_named_even_while_sound_is_off() {
    let dir = TestDir::new("player-found");
    stub(&dir, "paplay", 0o755);
    write_config(&dir, "play_sound = false\n");
    assert_eq!(
        rows(&doctor(&dir), "sound player"),
        ["[PASS] sound player on PATH (paplay)"]
    );
}

/// Doctor's desktop row for this `mode` and `XDG_CURRENT_DESKTOP`.
fn desktop_rows(home: &Path, mode: &str, desktop: Option<&str>) -> Vec<String> {
    write_config(home, &format!("mode = \"{mode}\"\n"));
    let out = claude_focus(home, &[home], desktop, &["doctor"]);
    [rows(&out, "desktop is"), rows(&out, "auto-focus works")].concat()
}

#[test]
fn a_desktop_without_a_backend_warns_that_auto_focus_is_off() {
    let dir = TestDir::new("desktop-other");
    const OFF: &str = "[WARN] auto-focus works on this desktop | auto-focus is off: on Wayland it needs GNOME, KDE Plasma or Sway, and XDG_CURRENT_DESKTOP";
    for other in ["Hyprland", "Budgie:GNOME"] {
        assert_eq!(
            desktop_rows(&dir, "both", Some(other)),
            [format!("{OFF} is \"{other}\"")]
        );
    }
    for unset in [None, Some("")] {
        assert_eq!(
            desktop_rows(&dir, "both", unset),
            [format!("{OFF} isn't set")]
        );
    }
}

#[test]
fn focus_only_fails_where_it_makes_alerts_do_nothing() {
    let dir = TestDir::new("desktop-focus-only");
    assert_eq!(
        desktop_rows(&dir, "focus-only", Some("Hyprland")),
        ["[FAIL] auto-focus works on this desktop | fix: claude-focus config set mode notify-only — alerts do nothing now, because auto-focus is off: on Wayland it needs GNOME, KDE Plasma or Sway, and XDG_CURRENT_DESKTOP is \"Hyprland\""]
    );
    assert_eq!(
        desktop_rows(&dir, "focus-only", Some("GNOME")),
        ["[PASS] desktop is GNOME"]
    );
}

#[test]
fn gnome_gets_no_desktop_warning() {
    let dir = TestDir::new("desktop-gnome");
    for desktop in ["GNOME", "ubuntu:GNOME"] {
        assert_eq!(
            desktop_rows(&dir, "both", Some(desktop)),
            ["[PASS] desktop is GNOME"]
        );
    }
}

#[test]
fn names_the_terminal_that_it_runs_in() {
    let dir = TestDir::new("terminal");
    let terminal = dir.join("my-terminal");
    std::fs::write(&terminal, "#!/bin/sh\necho $$\n\"$@\"\nexit\n").expect("write terminal");
    std::fs::set_permissions(&terminal, PermissionsExt::from_mode(0o755)).expect("chmod it");
    let found = |config: &str, desktop: &str| {
        write_config(&dir, config);
        let mut cmd = Command::new(&terminal);
        cmd.args([env!("CARGO_BIN_EXE_claude-focus"), "doctor"])
            .env_clear()
            .env("HOME", &*dir)
            .env("DBUS_SESSION_BUS_ADDRESS", common::address(&dir))
            .env("WAYLAND_DISPLAY", "wayland-0")
            .env("XDG_CURRENT_DESKTOP", desktop)
            .env("PATH", &*dir);
        let out = cmd.output().expect("run the terminal");
        let out = String::from_utf8_lossy(&out.stdout).into_owned();
        let pid = out.lines().next().expect("the terminal's PID");
        let row = format!("[PASS] terminal recognized (my-terminal, process {pid})");
        rows(&out, "terminal recognized").contains(&row)
    };
    let extra = "extra_terminals = [\"my-terminal\"]\n";
    assert!(found(extra, "GNOME"));
    assert!(!found("", "GNOME"));
    // Alerts don't look for the window then.
    assert!(!found(&format!("mode = \"notify-only\"\n{extra}"), "GNOME"));
    assert!(!found(extra, "Hyprland"));
}

#[test]
fn another_backend_is_asked_whether_it_answers() {
    let dir = TestDir::new("desktop-kwin");
    let row = || desktop_rows(&dir, "both", Some("KDE")).join("\n");
    let no_bus = row();
    assert!(
        no_bus.starts_with("[FAIL] auto-focus works on this desktop (KWin) | fix: "),
        "{no_bus}"
    );
    common::with_kwin(&dir, &[]);
    assert_eq!(row(), "[PASS] auto-focus works on this desktop (KWin)");
}

#[test]
fn notifications_only_gets_no_desktop_warning() {
    let dir = TestDir::new("desktop-notify-only");
    for desktop in ["KDE", "Hyprland"] {
        assert_eq!(desktop_rows(&dir, "notify-only", Some(desktop)), [""; 0]);
    }
}

#[test]
fn the_extension_is_only_checked_where_alerts_use_it() {
    let dir = TestDir::new("extension-unused");
    let extension_rows = |mode: &str, desktop: &str| {
        write_config(&dir, &format!("mode = \"{mode}\"\n"));
        let out = claude_focus(&dir, &[&dir], Some(desktop), &["doctor"]);
        rows(&out, "extension")
    };
    for mode in ["both", "focus-only"] {
        // Neither answering nor enabled.
        assert_eq!(extension_rows(mode, "GNOME").len(), 2, "{mode}");
        assert_eq!(extension_rows(mode, "KDE"), [""; 0], "{mode}");
    }
    assert_eq!(extension_rows("notify-only", "GNOME"), [""; 0]);
    assert_eq!(extension_rows("notify-only", "KDE"), [""; 0]);
}

#[test]
fn notifications_and_sound_are_not_checked_with_focus_only() {
    let dir = TestDir::new("notify-unused");
    // Everything they need is missing.
    let missing = |mode: &str| {
        write_config(
            &dir,
            &format!("mode = \"{mode}\"\nplay_sound = true\nsound_file = \"/no/such/file\"\n"),
        );
        let out = doctor(&dir);
        let mut found = rows(&out, "notify-send");
        found.extend(rows(&out, "sound"));
        found
    };
    for mode in ["both", "notify-only"] {
        let found = missing(mode);
        assert_eq!(found.len(), 3, "{mode}: {found:?}");
        assert!(
            found.iter().all(|row| row.starts_with("[FAIL]")),
            "{found:?}"
        );
    }
    assert_eq!(missing("focus-only"), [""; 0]);
}

#[test]
fn settings_per_type_are_checked() {
    let dir = TestDir::new("per-type");
    write_config(
        &dir,
        "mode = \"notify-only\"\nplay_sound = true\nsound_file = \"/dev/null\"\n\
         [notify.permission_prompt]\nsound = \"/no/such/file\"\n\
         [notify.idle_prompt]\nsound = \"none\"\ndebug_log = true\n\
         [notify.elicitation_dialog]\nurgency = \"low\"\n\
         [notify.auth_success]\nsound = \"/not/used\"\n",
    );
    let out = doctor(&dir);
    assert_eq!(
        rows(&out, "sound file"),
        [
            "[PASS] sound file exists",
            "[FAIL] sound file for permission_prompt exists | fix: set notify.permission_prompt.sound to a real path or \"none\"",
        ]
    );
    let ignored = rows(&out, "can't be used");
    assert_eq!(ignored.len(), 1, "{ignored:?}");
    assert!(ignored[0].contains("\"debug_log\" below [notify.idle_prompt]"));
}

/// Doctor's rows about the running extension, with `installed` as the version in
/// the installed metadata.json.
fn extension_rows(home: &Path, installed: u32) -> Vec<String> {
    extension_rows_with(home, &format!("{{\"version\": {installed}}}"))
}

/// The same with this text as the installed metadata.json.
fn extension_rows_with(home: &Path, metadata: &str) -> Vec<String> {
    let dir = home.join(".local/share/gnome-shell/extensions/focus-by-pid@claude.local");
    std::fs::create_dir_all(&dir).expect("create extension dir");
    std::fs::write(dir.join("metadata.json"), metadata).expect("write metadata.json");
    let out = doctor(home);
    let mut found = rows(&out, "extension answering on D-Bus");
    found.extend(rows(&out, "running extension"));
    found
}

const ANSWERING: &str = "[PASS] extension answering on D-Bus";
const NOT_ANSWERING: &str = "[FAIL] extension answering on D-Bus | fix: log out/in or restart GNOME Shell to load the extension";

#[test]
fn a_running_extension_is_compared_with_the_installed_one() {
    let dir = TestDir::new("extension-running");
    common::with_extension(&dir, || (true, false));
    assert_eq!(
        extension_rows(&dir, 7),
        [
            ANSWERING,
            "[PASS] running extension is the installed one (v7)"
        ]
    );
    let found = extension_rows(&dir, 8);
    assert!(
        found[1].starts_with("[WARN] running extension v7 is older than the installed v8"),
        "{found:?}"
    );
}

#[test]
fn an_extension_that_cannot_report_its_version_is_older() {
    let dir = TestDir::new("extension-old");
    common::with_old_extension(&dir);
    let found = extension_rows(&dir, 7);
    assert_eq!(found[0], ANSWERING);
    assert!(
        found[1].starts_with("[WARN] running extension is older than the installed v7"),
        "{found:?}"
    );
}

#[test]
fn a_shell_without_the_extension_says_which_version_it_is() {
    let dir = TestDir::new("extension-missing");
    common::without_extension(&dir);
    let not_loaded = format!("{NOT_ANSWERING} (GNOME Shell 49.1 is running)");
    assert_eq!(extension_rows(&dir, 7), [not_loaded.as_str()]);
    assert_eq!(
        extension_rows_with(&dir, r#"{"version": 7, "shell-version": ["48", "49"]}"#),
        [not_loaded.as_str()]
    );
}

#[test]
fn an_extension_not_made_for_the_running_shell_needs_an_update() {
    let dir = TestDir::new("extension-other-shell");
    common::without_extension(&dir);
    assert_eq!(
        extension_rows_with(&dir, r#"{"version": 7, "shell-version": ["47", "48"]}"#),
        ["[FAIL] extension answering on D-Bus | fix: update claude-focus — GNOME Shell 49.1 is running, but the installed extension is only for 47, 48"]
    );
}

#[test]
fn a_missing_or_hung_bus_does_not_answer() {
    let dir = TestDir::new("bus-missing");
    assert_eq!(extension_rows(&dir, 7), [NOT_ANSWERING]);
    let _bus = common::hung(&dir);
    assert_eq!(extension_rows(&dir, 7), [NOT_ANSWERING]);
}

#[test]
fn settings_that_cannot_be_used_are_reported() {
    let dir = TestDir::new("unusable");
    let report = |settings: &str| {
        write_config(&dir, settings);
        rows(&doctor(&dir), "a setting can't be used")
    };
    let row = |problem: &str| format!("[WARN] a setting can't be used | {problem}");
    // The last type alerts when it's in the file, though `config set` refuses it.
    let good = "quiet_hours = \"22:00-08:00\"\nborder_width = 0\nborder_color = \"#ff8800\"\n\
                notify_types = [\"idle_prompt\", \"elicitation_complete\"]\n";
    assert_eq!(report(good), [""; 0]);
    let bad = "play_sounds = true\nnotify_types = [\"permision_prompt\", \"idle_prompt\"]\n\
               notification_timeout_ms = 4000000000\nborder_width = 99\nborder_color = \"red\"\n\
               quiet_hours = \"22:00-24:00\"\n";
    assert_eq!(
        report(bad),
        [
            "unknown setting \"play_sounds\": `claude-focus config` shows the ones there are",
            "notify_types has an unknown notification type \"permision_prompt\": expected any of permission_prompt, idle_prompt, elicitation_dialog, auth_success",
            "notification_timeout_ms 4000000000 is too high, so it is 600000",
            "border_width 99 is too high, so it is 50",
            "border_color \"red\" isn't \"#rrggbb\", so it is \"#00ff41\"",
            "quiet_hours \"22:00-24:00\" isn't \"HH:MM-HH:MM\", so it is ignored",
        ]
        .map(row)
    );
}
