//! `claude-focus setup`, and what a claude-focus from a package does otherwise.
//! Runs the real binary from a folder that is laid out as a package's `/usr`.

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_claude-focus");
const EXTENSION: &str = "gnome-shell/extensions/focus-by-pid@claude.local";

/// `usr` with a package's files and `home`, with stand-ins for the programs that
/// it runs in `bin`. Removed afterwards.
struct Machine(PathBuf);

impl Machine {
    fn new(name: &str) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("setup-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["usr/bin", "usr/share/claude-focus", "bin", "home", "run"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::hard_link(BIN, root.join("usr/bin/claude-focus")).unwrap();
        std::fs::write(root.join("usr/share/claude-focus/channel"), "deb\n").unwrap();
        std::fs::create_dir_all(root.join("usr/share").join(EXTENSION)).unwrap();
        let bin = root.join("bin");
        common::stub(&bin, "claude", "echo '2.1.200 (Claude Code)'");
        // GNOME Shell doesn't know an extension that is new since it started.
        common::stub(&bin, "gnome-extensions", "exit 2");
        // `gsettings get|set <schema> <key> [value]`
        common::stub(
            &bin,
            "gsettings",
            r#"case "$1" in
  get) cat "$HOME/$3" 2>/dev/null || echo "@as []" ;;
  set) echo "$4" > "$HOME/$3" ;;
esac"#,
        );
        Self(root)
    }

    fn installed(&self) -> PathBuf {
        self.0.join("usr/bin/claude-focus")
    }

    fn home(&self, file: &str) -> PathBuf {
        self.0.join("home").join(file)
    }

    fn read(&self, file: &str) -> String {
        std::fs::read_to_string(self.home(file)).unwrap_or_default()
    }

    /// Put `text` in a file in the home folder.
    fn write(&self, file: &str, text: &str) {
        let path = self.home(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn run(&self, program: &Path, args: &[&str]) -> Output {
        Command::new(program)
            .args(args)
            .env_clear()
            .env("HOME", self.0.join("home"))
            .env("XDG_RUNTIME_DIR", self.0.join("run"))
            .env("XDG_DATA_DIRS", self.0.join("usr/share"))
            .env("XDG_CURRENT_DESKTOP", "GNOME")
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/dev/null")
            .env("SHELL", "false")
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.0.join("bin").display()),
            )
            .env(
                "CLAUDE_FOCUS_RELEASES_API",
                format!("file://{}", self.0.join("api.json").display()),
            )
            .env(
                "CLAUDE_FOCUS_DOWNLOAD_BASE",
                format!("file://{}", self.0.join("dl").display()),
            )
            .output()
            .unwrap()
    }

    /// What it prints with `args`, which must work.
    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(&self.installed(), args);
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{args:?}: {error}");
        String::from_utf8(out.stdout).unwrap()
    }

    /// The error with `args`, which must fail.
    fn fails(&self, args: &[&str]) -> String {
        let out = self.run(&self.installed(), args);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        String::from_utf8(out.stderr).unwrap()
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn setup_does_all_that_a_package_cannot_and_remove_undoes_it() {
    let m = Machine::new("whole");
    m.write(".claude/settings.json", r#"{"model": "opus"}"#);
    // Switched off before, as uninstall.sh does.
    let off = "['focus-by-pid@claude.local', 'a@b']";
    m.write("disabled-extensions", off);
    let out = m.ok(&["setup"]);
    assert!(out.contains("Enabled, from your next log-in"), "{out}");
    assert!(out.contains("[PASS] Notification hook registered"), "{out}");
    let enabled = "[PASS] extension enabled (from your next log-in)";
    assert!(out.contains(enabled), "{out}");

    let settings: serde_json::Value =
        serde_json::from_str(&m.read(".claude/settings.json")).unwrap();
    let command = m.installed().to_string_lossy().into_owned();
    // With the hooks that only newer versions of Claude Code know.
    for event in ["Notification", "SessionStart", "PermissionRequest"] {
        let hook = &settings["hooks"][event][0]["hooks"][0];
        assert_eq!(hook["command"], command, "{event}");
    }
    assert!(m.home(".config/claude-focus/config.toml").exists());
    assert_eq!(
        m.read("enabled-extensions"),
        "['focus-by-pid@claude.local']\n"
    );

    assert_eq!(m.read("disabled-extensions"), "['a@b']\n");

    let before = m.read(".claude/settings.json");
    m.write(".config/claude-focus/config.toml", "enabled = false\n");
    let out = m.ok(&["setup"]);
    assert!(out.contains("Config already exists, skipping"), "{out}");
    assert_eq!(m.read(".claude/settings.json"), before);
    assert_eq!(
        m.read(".config/claude-focus/config.toml"),
        "enabled = false\n"
    );

    m.write(".cache/claude-focus/update-check.json", "{}");
    m.write(".local/state/claude-focus/debug.log", "");
    std::fs::create_dir_all(m.0.join("run/claude-focus/sessions")).unwrap();
    let out = m.ok(&["setup", "--remove"]);
    assert!(out.contains("sudo apt remove claude-focus"), "{out}");
    let settings: serde_json::Value =
        serde_json::from_str(&m.read(".claude/settings.json")).unwrap();
    assert_eq!(settings, serde_json::json!({"model": "opus"}));
    assert_eq!(m.read("enabled-extensions"), "[]\n");
    for gone in [".cache/claude-focus", ".local/state/claude-focus"] {
        assert!(!m.home(gone).exists(), "{gone}");
    }
    assert!(!m.0.join("run/claude-focus").exists());
    assert!(m.home(".config/claude-focus/config.toml").exists());
    assert!(m.installed().exists());
}

#[test]
fn remove_deletes_nothing_if_it_cannot_take_the_hooks_out() {
    let m = Machine::new("broken");
    m.write(".claude/settings.json", "{ not json");
    m.write(".cache/claude-focus/update-check.json", "{}");
    let error = m.fails(&["setup", "--remove"]);
    assert!(error.contains("not valid JSON"), "{error}");
    assert_eq!(m.read(".claude/settings.json"), "{ not json");
    assert!(m.home(".cache/claude-focus/update-check.json").exists());
}

#[test]
fn an_extension_that_the_shell_knows_is_enabled_by_the_shell() {
    let m = Machine::new("known");
    common::stub(
        &m.0.join("bin"),
        "gnome-extensions",
        r#"echo "$*" >> "$HOME/calls""#,
    );
    let out = m.ok(&["enable-extension"]);
    assert_eq!(out, "    Enabled\n");
    assert_eq!(m.read("calls"), "enable focus-by-pid@claude.local\n");
    assert!(!m.home("enabled-extensions").exists());
}

#[test]
fn an_extension_that_stays_off_is_not_called_enabled() {
    let m = Machine::new("no-bus");
    // As without a session bus: a warning, but no error.
    common::stub(
        &m.0.join("bin"),
        "gsettings",
        r#"[ "$1" = set ] || echo "@as []""#,
    );
    let out = m.ok(&["enable-extension"]);
    assert!(out.contains("[warn] that didn't work"), "{out}");
    let out = m.run(&m.installed(), &["doctor"]).stdout;
    let out = String::from_utf8(out).unwrap();
    let row = "[FAIL] extension enabled\n         fix: claude-focus setup\n";
    assert!(out.contains(row), "{out}");
}

#[test]
fn without_an_installed_binary_nothing_is_set_up() {
    let m = Machine::new("source");
    // This one isn't from a package, so the hooks would run the one in the home
    // folder.
    let out = m.run(Path::new(BIN), &["setup"]);
    let error = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        error.contains(".local/bin/claude-focus for Claude Code to run"),
        "{error}"
    );
    assert!(!m.home(".claude/settings.json").exists());
    assert!(!m.home(".config").exists());
}

#[test]
fn a_package_is_not_updated_from_a_release() {
    let m = Machine::new("update");
    std::fs::write(
        m.0.join("api.json"),
        r#"{"tag_name":"v99.0.0","html_url":"https://example.invalid/v99.0.0"}"#,
    )
    .unwrap();
    let check: serde_json::Value =
        serde_json::from_str(&m.ok(&["update", "--check", "--json"])).unwrap();
    assert_eq!(check["channel"], "deb");
    assert_eq!(check["update_available"], true);
    let how = check["how_to_update"].as_str().unwrap();
    assert!(how.contains("sudo apt install"), "{how}");
    assert!(m.ok(&["update", "--check"]).contains(how));
    for args in [&["update"][..], &["update", "--force"]] {
        assert!(m.fails(args).contains(how), "{args:?}");
    }
    assert!(!m.home(".local").exists());
}

#[test]
fn a_package_downloads_the_next_one() {
    let m = Machine::new("download");
    let name = format!("claude-focus-{}.deb", std::env::consts::ARCH);
    let release = m.0.join("dl/v99.0.0");
    std::fs::create_dir_all(&release).unwrap();
    std::fs::write(
        m.0.join("api.json"),
        r#"{"tag_name":"v99.0.0","html_url":"https://example.invalid/v99.0.0"}"#,
    )
    .unwrap();
    std::fs::write(release.join(&name), "new").unwrap();
    let sums = |of: &str| {
        let script = format!("printf {of} | sha256sum | sed 's/-$/{name}/' > SHA256SUMS");
        let mut sh = Command::new("sh");
        let status = sh.args(["-c", &script]).current_dir(&release).status();
        assert!(status.unwrap().success());
    };
    // The one from the last update is still there.
    m.write(&format!("My Downloads/{name}"), "old");
    let folder = m.home("My Downloads");
    let folder = folder.to_str().unwrap();
    let files = || std::fs::read_dir(folder).unwrap().count();

    sums("other");
    let error = m.fails(&["update", "--download", folder]);
    assert!(error.contains("checksum mismatch"), "{error}");
    assert_eq!(m.read(&format!("My Downloads/{name}")), "old");
    assert_eq!(files(), 1);

    sums("new");
    let out = m.ok(&["update", "--download", folder, "--json"]);
    let out: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(out["version"], "99.0.0");
    let path = std::fs::canonicalize(folder).unwrap().join(&name);
    let install = format!("sudo apt install '{}'", path.display());
    assert_eq!(out["install"], install);
    assert_eq!(m.read(&format!("My Downloads/{name}")), "new");
    assert_eq!(files(), 1);
    assert!(m.ok(&["update", "--download", folder]).contains(&install));

    let error = m.fails(&["update", "--download", "/nowhere"]);
    assert!(error.contains("can't save it in /nowhere"), "{error}");
}

#[test]
fn doctor_tells_about_files_that_go_before_the_package() {
    let m = Machine::new("twice");
    const LABEL: &str = "claude-focus is installed twice";
    let doctor = || {
        let out = m.run(&m.installed(), &["doctor"]);
        String::from_utf8(out.stdout).unwrap()
    };
    let out = doctor();
    assert!(!out.contains(LABEL), "{out}");

    let extension = m.home(".local/share").join(EXTENSION);
    std::fs::create_dir_all(&extension).unwrap();
    m.write(".local/bin/claude-focus", "");
    let out = doctor();
    assert!(out.contains(&format!("[WARN] {LABEL}")), "{out}");
    let remove = format!(
        "rm -r {} {}, then claude-focus setup",
        m.home(".local/bin/claude-focus").display(),
        extension.display()
    );
    assert!(out.contains(&remove), "{out}");
}
