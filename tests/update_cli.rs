//! End-to-end `claude-focus update` against a fake release served from disk
//! (file:// URLs via the CLAUDE_FOCUS_RELEASES_API / _DOWNLOAD_BASE
//! overrides), so the real download → checksum → unpack → install.sh path
//! runs without touching GitHub. Needs curl, tar and sha256sum, as the
//! command itself does.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_claude-focus");
const REPO: &str = env!("CARGO_MANIFEST_DIR");

struct Fake {
    root: PathBuf,
}

impl Fake {
    /// A temp HOME plus a release `tag` whose tarball says VERSION=`version`.
    fn new(name: &str, tag: &str, version: &str) -> Fake {
        let root = std::env::temp_dir().join(format!("cf-upd-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("home")).unwrap();
        let fake_bin = root.join("fake-claude-focus");
        std::fs::write(
            &fake_bin,
            // It leaves the settings to the real one.
            format!(
                "#!/usr/bin/env bash\n[ \"$1\" = hooks ] && exec {BIN:?} \"$@\"\n\
                 echo \"claude-focus {version} (fake)\"\nexit 0\n"
            ),
        )
        .unwrap();
        make_executable(&fake_bin);

        let dl = root.join("dl").join(tag);
        let status = Command::new("bash")
            .arg(Path::new(REPO).join("scripts/package-release.sh"))
            .arg(&fake_bin)
            .arg(std::env::consts::ARCH)
            .arg(&dl)
            .env("RELEASE_VERSION", version)
            .output()
            .unwrap();
        assert!(
            status.status.success(),
            "{}",
            String::from_utf8_lossy(&status.stderr)
        );
        let f = Fake { root };
        f.sh(tag, "sha256sum claude-focus-*-linux.tar.gz > SHA256SUMS");
        f.set_latest(tag);
        f
    }

    /// Run this in the folder with the downloads of release `tag`.
    fn sh(&self, tag: &str, script: &str) {
        let status = Command::new("sh")
            .args(["-ec", script])
            .current_dir(self.root.join("dl").join(tag))
            .status()
            .unwrap();
        assert!(status.success(), "{script}");
    }

    fn set_latest(&self, tag: &str) {
        std::fs::write(
            self.root.join("api.json"),
            format!(r#"{{"tag_name":"{tag}","html_url":"https://example.invalid/{tag}"}}"#),
        )
        .unwrap();
    }

    fn home(&self) -> PathBuf {
        self.root.join("home")
    }

    fn installed(&self) -> PathBuf {
        self.home().join(".local/bin/claude-focus")
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(BIN)
            .args(args)
            .env("HOME", self.home())
            .env("XDG_CACHE_HOME", self.root.join("cache"))
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("CLAUDE_FOCUS_DEBUG")
            .env(
                "CLAUDE_FOCUS_RELEASES_API",
                format!("file://{}", self.root.join("api.json").display()),
            )
            .env(
                "CLAUDE_FOCUS_DOWNLOAD_BASE",
                format!("file://{}", self.root.join("dl").display()),
            )
            .output()
            .unwrap()
    }

    fn json(&self, args: &[&str]) -> serde_json::Value {
        let out = self.run(args);
        serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|_| panic!("not JSON: {}", String::from_utf8_lossy(&out.stdout)))
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn make_executable(p: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn check_reports_a_newer_release() {
    let f = Fake::new("check", "v9.9.9", "9.9.9");
    let v = f.json(&["update", "--check", "--json"]);
    assert_eq!(v["latest"], "9.9.9");
    assert_eq!(v["update_available"], true);
    assert_eq!(v["channel"], "source");
    assert!(v["error"].is_null());
}

#[test]
fn source_build_refuses_without_force() {
    let f = Fake::new("source", "v9.9.9", "9.9.9");
    let out = f.run(&["update"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("git pull && make update"));
    assert!(!f.installed().exists());
}

#[test]
fn force_update_installs_the_release() {
    let f = Fake::new("install", "v9.9.9", "9.9.9");
    let v = f.json(&["update", "--force", "--json"]);
    assert_eq!(v["updated"], true, "{v}");
    assert_eq!(v["to"], "9.9.9");
    // A fresh home has no extension yet, so the installer asks for a log-out.
    assert_eq!(v["relogin_needed"], true);
    let installed = std::fs::read_to_string(f.installed()).unwrap();
    assert!(installed.contains("9.9.9 (fake)"));
    assert!(f
        .home()
        .join(".local/share/gnome-shell/extensions/focus-by-pid@claude.local/prefs.js")
        .exists());
}

#[test]
fn a_release_that_says_it_in_other_words_still_needs_a_relogin() {
    let f = Fake::new("words", "v9.9.9", "9.9.9");
    f.sh(
        "v9.9.9",
        "tar xzf *.tar.gz
         grep -q 'Log out/in to load' claude-focus/scripts/install.sh
         sed -i 's|Log out/in to load|Sign in again for|' claude-focus/scripts/install.sh
         tar czf *.tar.gz claude-focus
         sha256sum *.tar.gz > SHA256SUMS",
    );
    let v = f.json(&["update", "--force", "--json"]);
    assert_eq!(v["updated"], true, "{v}");
    assert_eq!(v["relogin_needed"], true, "{v}");
}

#[test]
fn settings_window_only_update_needs_no_relogin() {
    let f = Fake::new("prefs", "v9.9.9", "9.9.9");
    f.json(&["update", "--force", "--json"]);
    // Make the installed copy an older one that differs only in the settings
    // window and the versions.
    let ext = f
        .home()
        .join(".local/share/gnome-shell/extensions/focus-by-pid@claude.local");
    std::fs::write(ext.join("prefs.js"), "// older\n").unwrap();
    let meta = ext.join("metadata.json");
    let text = std::fs::read_to_string(&meta).unwrap();
    let version = serde_json::from_str::<serde_json::Value>(&text).unwrap()["version"].to_string();
    let older = text.replace(&format!("\"version\": {version}"), "\"version\": 1");
    assert_ne!(older, text);
    std::fs::write(&meta, with_older_name(&older)).unwrap();

    let v = f.json(&["update", "--force", "--json"]);
    assert_eq!(v["updated"], true, "{v}");
    assert_eq!(v["relogin_needed"], false, "{v}");
    assert_eq!(std::fs::read_to_string(&meta).unwrap(), text);
}

#[test]
fn update_without_extension_changes_needs_no_relogin() {
    let f = Fake::new("name", "v9.9.9", "9.9.9");
    f.json(&["update", "--force", "--json"]);
    let meta = f
        .home()
        .join(".local/share/gnome-shell/extensions/focus-by-pid@claude.local/metadata.json");
    let text = std::fs::read_to_string(&meta).unwrap();
    std::fs::write(&meta, with_older_name(&text)).unwrap();

    let v = f.json(&["update", "--force", "--json"]);
    assert_eq!(v["updated"], true, "{v}");
    assert_eq!(v["relogin_needed"], false, "{v}");
    assert_eq!(std::fs::read_to_string(&meta).unwrap(), text);
}

/// The text of a `metadata.json`, with the `version-name` of an older release.
fn with_older_name(metadata: &str) -> String {
    let name = concat!("\"version-name\": \"", env!("CARGO_PKG_VERSION"), "\"");
    let older = metadata.replace(name, "\"version-name\": \"0.0.1\"");
    assert_ne!(older, metadata);
    older
}

#[test]
fn update_adds_missing_hooks_but_does_not_depend_on_them() {
    let f = Fake::new("hooks", "v9.9.9", "9.9.9");
    let claude = f.home().join(".local/bin/claude");
    std::fs::create_dir_all(claude.parent().unwrap()).unwrap();
    std::fs::write(&claude, "#!/bin/sh\necho '2.1.200 (Claude Code)'\n").unwrap();
    make_executable(&claude);
    let settings = f.home().join(".claude/settings.json");

    let v = f.json(&["update", "--force", "--json"]);
    assert_eq!(v["updated"], true, "{v}");
    let text = std::fs::read_to_string(&settings).unwrap();
    assert!(text.contains("PermissionRequest"), "{text}");

    std::fs::write(&settings, "{ not json").unwrap();
    let v = f.json(&["update", "--force", "--json"]);
    assert_eq!(v["updated"], true, "{v}");
    assert_eq!(std::fs::read_to_string(&settings).unwrap(), "{ not json");
}

#[test]
fn checksum_mismatch_installs_nothing() {
    let f = Fake::new("badsum", "v9.9.9", "9.9.9");
    let sums = f.root.join("dl/v9.9.9/SHA256SUMS");
    let text = std::fs::read_to_string(&sums).unwrap();
    std::fs::write(&sums, format!("{}{}", "0".repeat(64), &text[64..])).unwrap();
    let out = f.run(&["update", "--force"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("checksum mismatch"));
    assert!(!f.installed().exists());
}

#[test]
fn release_with_wrong_version_inside_is_refused() {
    // Tag says 9.9.8, tarball says 9.9.9.
    let f = Fake::new("mislabel", "v9.9.8", "9.9.9");
    let out = f.run(&["update", "--force"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("refusing to install"));
    assert!(!f.installed().exists());
}

#[test]
fn checks_are_cached_until_refresh() {
    let f = Fake::new("cache", "v9.9.9", "9.9.9");
    assert_eq!(f.json(&["update", "--check", "--json"])["latest"], "9.9.9");
    f.set_latest("v9.9.10");
    assert_eq!(f.json(&["update", "--check", "--json"])["latest"], "9.9.9");
    assert_eq!(
        f.json(&["update", "--check", "--refresh", "--json"])["latest"],
        "9.9.10"
    );
}

#[test]
fn unreachable_api_is_an_error_in_json_not_a_crash() {
    let f = Fake::new("offline", "v9.9.9", "9.9.9");
    std::fs::remove_file(f.root.join("api.json")).unwrap();
    let v = f.json(&["update", "--check", "--refresh", "--json"]);
    assert!(v["error"].is_string());
    assert_eq!(v["update_available"], false);
}

#[test]
fn an_error_in_json_says_what_caused_it() {
    let f = Fake::new("bad-answer", "v9.9.9", "9.9.9");
    std::fs::write(f.root.join("api.json"), "<html>").unwrap();
    for args in [
        &["update", "--check", "--refresh", "--json"][..],
        &["update", "--force", "--json"],
    ] {
        let v = f.json(args);
        assert_eq!(
            v["error"], "unexpected answer from GitHub: expected value at line 1 column 1",
            "{args:?}"
        );
    }
}
