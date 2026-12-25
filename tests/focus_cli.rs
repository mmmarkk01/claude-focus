//! What `claude-focus focus <session>` says when it can't raise the window.
//! Runs the real binary with only stubs for `gdbus` and `tmux`, or nothing, on its PATH.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const NO_ANSWER: &str =
    "claude-focus: the GNOME extension didn't answer (see `claude-focus doctor`)\n";

/// A folder inside target/ for one test in one run, removed afterwards. It
/// holds one tracked session, `abc`, and is the binary's HOME, runtime
/// directory and PATH.
struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("focus-{name}-{}", std::process::id()));
        let sessions = dir.join("claude-focus/sessions");
        std::fs::create_dir_all(&sessions).expect("create sessions dir");
        std::fs::write(
            sessions.join("abc.json"),
            r#"{"id":"abc","precise":true,"requests":[],"idle":true}"#,
        )
        .expect("write session");
        Self(dir)
    }

    /// Put a `gdbus` on the PATH that notes it was called, then runs `body`.
    fn with_gdbus(self, body: &str) -> Self {
        let asked = self.0.join("asked");
        self.stub("gdbus", &format!(": > '{}'; {body}", asked.display()));
        self
    }

    /// Put the session in pane `%3` of a tmux that has one client, and note the
    /// pane that gets selected.
    fn in_tmux(self) -> Self {
        std::fs::write(
            self.0.join("claude-focus/sessions/abc.json"),
            r#"{"id":"abc","precise":true,"requests":[],"idle":true,"tmux":{"socket":"/s","pane":"%3"}}"#,
        )
        .expect("write session");
        let selected = self.0.join("selected");
        self.stub(
            "tmux",
            &format!(
                "case \"$3\" in\ndisplay-message) echo '$0' ;;\nlist-clients) echo '$0 1 999999999 /dev/pts/1' ;;\nselect-pane) echo \"$5\" > '{}' ;;\nesac",
                selected.display()
            ),
        );
        self
    }

    /// `sh` writes the file, so no other test's fork can hold it open for
    /// writing: running it would then fail with "Text file busy".
    fn stub(&self, name: &str, body: &str) {
        let file = self.0.join(name);
        let written = Command::new("sh")
            .args(["-c", r#"printf '#!/bin/sh\n%s\n' "$1" > "$0""#])
            .arg(&file)
            .arg(body)
            .status()
            .expect("run sh");
        assert!(written.success());
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755))
            .expect("chmod stub");
    }

    fn asked(&self) -> bool {
        self.0.join("asked").exists()
    }

    /// Run `focus abc` with this `XDG_CURRENT_DESKTOP`; return whether it
    /// succeeded, and its stderr.
    fn focus(&self, desktop: Option<&str>) -> (bool, String) {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_claude-focus"));
        cmd.args(["focus", "abc"])
            .env_clear()
            .env("HOME", &self.0)
            .env("XDG_CONFIG_HOME", self.0.join(".config"))
            .env("XDG_RUNTIME_DIR", &self.0)
            .env("PATH", &self.0);
        if let Some(d) = desktop {
            cmd.env("XDG_CURRENT_DESKTOP", d);
        }
        let out = cmd.output().expect("run claude-focus");
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn another_desktop_is_named_and_the_extension_not_asked() {
    let home = Home::new("desktop").with_gdbus("echo '(true, false)'");
    for (desktop, found) in [
        (Some("KDE"), "is \"KDE\""),
        (Some("Budgie:GNOME"), "is \"Budgie:GNOME\""),
        (
            Some("GNOME-Flashback:GNOME"),
            "is \"GNOME-Flashback:GNOME\"",
        ),
        (Some(""), "isn't set"),
        (None, "isn't set"),
    ] {
        let message = format!(
            "claude-focus: can't raise the window: it needs GNOME Shell, and XDG_CURRENT_DESKTOP {found}\n"
        );
        assert_eq!(home.focus(desktop), (false, message));
    }
    assert!(!home.asked());
}

#[test]
fn a_missing_gdbus_is_named() {
    let home = Home::new("no-gdbus");
    let message = "claude-focus: can't raise the window: it needs gdbus, which isn't on PATH (install libglib2.0-bin)\n";
    assert_eq!(home.focus(Some("GNOME")), (false, message.into()));
}

#[test]
fn an_extension_that_does_not_answer_is_still_blamed() {
    let home = Home::new("no-answer").with_gdbus("exit 1");
    assert_eq!(home.focus(Some("GNOME")), (false, NO_ANSWER.into()));
    assert!(home.asked());
}

#[test]
fn an_answer_is_reported_as_before() {
    let raised = Home::new("raised").with_gdbus("echo '(true, false)'");
    assert_eq!(raised.focus(Some("GNOME")), (true, String::new()));

    let not_found = Home::new("not-found").with_gdbus("echo '(false, false)'");
    let message = "claude-focus: couldn't find that session's terminal window\n";
    assert_eq!(not_found.focus(Some("GNOME")), (false, message.into()));
}

#[test]
fn in_tmux_it_says_that_the_pane_is_showing() {
    let run = |name, gdbus, desktop| {
        let home = Home::new(name).with_gdbus(gdbus).in_tmux();
        let result = home.focus(Some(desktop));
        let selected = std::fs::read_to_string(home.0.join("selected")).expect("pane selected");
        assert_eq!(selected, "%3\n");
        result
    };
    let but = |problem: &str| {
        let message = format!("claude-focus: switched to its tmux pane, but {problem}\n");
        (false, message)
    };
    assert_eq!(
        run("tmux-desktop", "exit 1", "KDE"),
        but("can't raise the window: it needs GNOME Shell, and XDG_CURRENT_DESKTOP is \"KDE\"")
    );
    assert_eq!(
        run("tmux-no-answer", "exit 1", "GNOME"),
        but("the GNOME extension didn't answer (see `claude-focus doctor`)")
    );
    assert_eq!(
        run("tmux-not-found", "echo '(false, false)'", "GNOME"),
        but("couldn't find that session's terminal window")
    );
    assert_eq!(
        run("tmux-raised", "echo '(true, false)'", "GNOME"),
        (true, String::new())
    );
}
