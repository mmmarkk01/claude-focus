//! How `claude-focus doctor` finds the programs it needs. Runs the real binary
//! with a PATH that holds only stubs, so there is no `sh` to ask.

use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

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

/// Doctor's "notify-send on PATH" line with `path` as the PATH.
fn notify_send_line(home: &Path, path: &[&Path]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_claude-focus"))
        .arg("doctor")
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("PATH", std::env::join_paths(path).expect("join PATH"))
        .output()
        .expect("run doctor");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find(|l| l.contains("notify-send on PATH"))
        .expect("doctor reports notify-send")
        .trim()
        .to_string()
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
