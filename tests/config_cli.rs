//! Integration tests for the commands the GNOME UI drives: `on`, `off`,
//! `config get --json`, `config set`, `precise`. Hermetic: each test gets its
//! own HOME.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_claude-focus");

fn temp_home(tag: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!("cf-cfg-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).expect("create temp HOME");
    home
}

fn run(home: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .env("HOME", home)
        .env_remove("XDG_CONFIG_HOME")
        .env("PATH", "")
        .output()
        .expect("run claude-focus")
}

fn json(home: &Path) -> serde_json::Value {
    let out = run(home, &["config", "get", "--json"]);
    assert!(out.status.success());
    serde_json::from_slice(&out.stdout).expect("valid JSON")
}

fn config_file(home: &Path) -> PathBuf {
    home.join(".config/claude-focus/config.toml")
}

#[test]
fn off_then_on_round_trips_through_json() {
    let home = temp_home("onoff");
    assert_eq!(json(&home)["exists"], false);
    assert_eq!(json(&home)["config"]["enabled"], true);

    assert!(run(&home, &["off"]).status.success());
    let v = json(&home);
    assert_eq!(v["exists"], true);
    assert_eq!(v["config"]["enabled"], false);
    // First write seeds the commented template.
    let text = std::fs::read_to_string(config_file(&home)).unwrap();
    assert!(text.contains("# Mode:"));

    assert!(run(&home, &["on"]).status.success());
    assert_eq!(json(&home)["config"]["enabled"], true);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn invalid_set_exits_nonzero_and_leaves_file_untouched() {
    let home = temp_home("invalid");
    assert!(run(&home, &["config", "set", "mode", "notify-only"])
        .status
        .success());
    let before = std::fs::read_to_string(config_file(&home)).unwrap();

    let out = run(&home, &["config", "set", "mode", "loud"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("invalid mode"));
    assert_eq!(std::fs::read_to_string(config_file(&home)).unwrap(), before);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn json_reports_api_version() {
    let home = temp_home("api");
    let v = json(&home);
    assert!(v["api"].as_u64().unwrap() >= 1);
    assert!(v["path"]
        .as_str()
        .unwrap()
        .ends_with("claude-focus/config.toml"));
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn hook_still_exits_zero_when_off() {
    use std::io::Write;
    let home = temp_home("hookoff");
    assert!(run(&home, &["off"]).status.success());
    let mut child = Command::new(BIN)
        .env("HOME", &home)
        .env_remove("XDG_CONFIG_HOME")
        .env("PATH", "")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(br#"{"notification_type":"permission_prompt"}"#)
        .unwrap();
    assert!(child.wait().unwrap().success());
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn set_keeps_a_symlinked_config_a_symlink() {
    let home = temp_home("symlink");
    let real = home.join("dotfiles/claude-focus.toml");
    std::fs::create_dir_all(real.parent().unwrap()).unwrap();
    std::fs::write(&real, "mode = \"both\"\n").unwrap();
    std::fs::create_dir_all(config_file(&home).parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&real, config_file(&home)).unwrap();

    assert!(run(&home, &["off"]).status.success());
    let meta = std::fs::symlink_metadata(config_file(&home)).unwrap();
    assert!(meta.file_type().is_symlink(), "link was replaced by a file");
    assert!(std::fs::read_to_string(&real)
        .unwrap()
        .contains("enabled = false"));
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn dangling_symlink_gets_its_target_created() {
    let home = temp_home("dangling");
    let real = home.join("dotfiles/claude-focus.toml"); // doesn't exist yet
    std::fs::create_dir_all(config_file(&home).parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&real, config_file(&home)).unwrap();

    assert!(run(&home, &["off"]).status.success());
    let meta = std::fs::symlink_metadata(config_file(&home)).unwrap();
    assert!(meta.file_type().is_symlink(), "link was replaced by a file");
    assert!(std::fs::read_to_string(&real)
        .unwrap()
        .contains("enabled = false"));
    // The UI is told to watch the target too.
    let v = json(&home);
    assert_eq!(v["watch_paths"].as_array().unwrap().len(), 2);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn unreadable_config_is_an_error_not_missing() {
    let home = temp_home("latin1");
    std::fs::create_dir_all(config_file(&home).parent().unwrap()).unwrap();
    std::fs::write(config_file(&home), b"# caf\xe9\nenabled = false\n").unwrap();
    let v = json(&home);
    assert_eq!(v["exists"], true);
    assert!(v["error"].is_string());
    let _ = std::fs::remove_dir_all(&home);
}

/// Claude Code's settings in `home`; `None` when there are none.
fn claude_settings(home: &Path) -> Option<String> {
    std::fs::read_to_string(home.join(".claude/settings.json")).ok()
}

#[test]
fn precise_changes_only_its_own_line_of_claudes_settings() {
    use std::os::unix::fs::PermissionsExt;
    let home = temp_home("precise");
    let path = home.join(".claude/settings.json");
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    // The keys aren't sorted, and must stay so.
    let off = r#"{
  "model": "opus",
  "env": {
    "Z_KEY": "secret",
    "A_KEY": "é"
  },
  "hooks": {}
}
"#;
    let on = off.replace(
        "\"é\"\n",
        "\"é\",\n    \"CLAUDE_CODE_DISABLE_TERMINAL_TITLE\": \"1\"\n",
    );
    std::fs::write(&path, off).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(json(&home)["precise_matching"], false);

    for (word, expected) in [("on", on.as_str()), ("off", off)] {
        assert!(run(&home, &["precise", word]).status.success());
        assert_eq!(claude_settings(&home).as_deref(), Some(expected));
        assert_eq!(json(&home)["precise_matching"], word == "on");
        let out = run(&home, &["precise"]).stdout;
        assert_eq!(
            String::from_utf8_lossy(&out),
            format!("precise matching is {word}\n")
        );
    }
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn precise_works_without_claude_settings() {
    let home = temp_home("precise-new");
    assert!(run(&home, &["precise", "off"]).status.success());
    assert_eq!(claude_settings(&home), None); // nothing to change
    assert!(run(&home, &["precise", "on"]).status.success());
    assert_eq!(json(&home)["precise_matching"], true);
    assert!(run(&home, &["precise", "off"]).status.success());
    assert_eq!(claude_settings(&home).as_deref(), Some("{}"));
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn precise_leaves_settings_it_does_not_understand_alone() {
    let home = temp_home("precise-broken");
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    for text in ["{not json", "[]", r#"{"env": "x"}"#] {
        std::fs::write(home.join(".claude/settings.json"), text).unwrap();
        let out = run(&home, &["precise", "on"]);
        assert_eq!(out.status.code(), Some(1), "{text}");
        let why = String::from_utf8_lossy(&out.stderr);
        assert!(why.contains(".claude/settings.json"), "{why}");
        assert_eq!(claude_settings(&home).as_deref(), Some(text));
    }
    assert_eq!(run(&home, &["precise", "yes"]).status.code(), Some(1));
    let _ = std::fs::remove_dir_all(&home);
}
