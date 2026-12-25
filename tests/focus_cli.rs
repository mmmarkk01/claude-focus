//! What `claude-focus focus <session>` says when it can't raise the window.
//! Runs the real binary with a session bus of its own, and only a stub `tmux`, or
//! nothing, on its PATH.

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// What the extension answers: `(found, already_focused)`.
const RAISED: fn() -> (bool, bool) = || (true, false);
const NOT_FOUND: fn() -> (bool, bool) = || (false, false);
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

    /// Run `focus abc` with this `XDG_CURRENT_DESKTOP`; return whether it
    /// succeeded, and its stderr.
    fn focus(&self, desktop: Option<&str>) -> (bool, String) {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_claude-focus"));
        cmd.args(["focus", "abc"])
            .env_clear()
            .env("HOME", &self.0)
            .env("XDG_CONFIG_HOME", self.0.join(".config"))
            .env("XDG_RUNTIME_DIR", &self.0)
            .env("DBUS_SESSION_BUS_ADDRESS", common::address(&self.0))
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
    let home = Home::new("desktop");
    let calls = common::with_extension(&home.0, RAISED);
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
    assert_eq!(calls.list(), [""; 0]);
}

#[test]
fn an_extension_that_does_not_answer_is_still_blamed() {
    let no_bus = Home::new("no-bus");
    assert_eq!(no_bus.focus(Some("GNOME")), (false, NO_ANSWER.into()));

    let not_loaded = Home::new("not-loaded");
    common::without_extension(&not_loaded.0);
    assert_eq!(not_loaded.focus(Some("GNOME")), (false, NO_ANSWER.into()));
}

#[test]
fn an_answer_is_reported_as_before() {
    let raised = Home::new("raised");
    common::with_extension(&raised.0, RAISED);
    assert_eq!(raised.focus(Some("GNOME")), (true, String::new()));

    let not_found = Home::new("not-found");
    common::with_extension(&not_found.0, NOT_FOUND);
    let message = "claude-focus: couldn't find that session's terminal window\n";
    assert_eq!(not_found.focus(Some("GNOME")), (false, message.into()));
}

#[test]
fn in_tmux_it_says_that_the_pane_is_showing() {
    // Without an `answer` the extension isn't loaded.
    let run = |name, answer: Option<fn() -> (bool, bool)>, desktop| {
        let home = Home::new(name).in_tmux();
        match answer {
            Some(answer) => drop(common::with_extension(&home.0, answer)),
            None => common::without_extension(&home.0),
        }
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
        run("tmux-desktop", None, "KDE"),
        but("can't raise the window: it needs GNOME Shell, and XDG_CURRENT_DESKTOP is \"KDE\"")
    );
    assert_eq!(
        run("tmux-no-answer", None, "GNOME"),
        but("the GNOME extension didn't answer (see `claude-focus doctor`)")
    );
    assert_eq!(
        run("tmux-not-found", Some(NOT_FOUND), "GNOME"),
        but("couldn't find that session's terminal window")
    );
    assert_eq!(
        run("tmux-raised", Some(RAISED), "GNOME"),
        (true, String::new())
    );
}
