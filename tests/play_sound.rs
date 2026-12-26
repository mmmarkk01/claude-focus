//! `claude-focus play-sound`, which the settings window runs to preview a sound.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// A folder inside target/ for one test in one run, removed afterwards. It is the
/// binary's HOME and PATH.
struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("play-sound-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    /// Whether it succeeded, and what it wrote to stdout and stderr.
    fn play(&self, file: &str) -> (bool, String, String) {
        let out = Command::new(env!("CARGO_BIN_EXE_claude-focus"))
            .args(["play-sound", file])
            .env_clear()
            .env("HOME", &self.0)
            .env("PATH", &self.0)
            .output()
            .unwrap();
        let text = |bytes| String::from_utf8(bytes).unwrap();
        (out.status.success(), text(out.stdout), text(out.stderr))
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn it_plays_the_file_with_the_first_player_there_is() {
    let home = Home::new("players");
    let played = home.0.join("played");
    // It goes on for longer than anybody wants to wait.
    let body = |name| {
        format!(
            "echo \"{name} $*\" > '{0}.new'\n/bin/mv '{0}.new' '{0}'\nexec /bin/sleep 5",
            played.display()
        )
    };
    common::stub(&home.0, "ffplay", &body("ffplay"));
    common::stub(&home.0, "canberra-gtk-play", &body("canberra-gtk-play"));

    let start = Instant::now();
    assert_eq!(
        home.play("/a sound.oga"),
        (
            true,
            "playing with canberra-gtk-play\n".into(),
            String::new()
        )
    );
    assert!(start.elapsed() < Duration::from_secs(4), "it waited");
    while !played.exists() {
        assert!(start.elapsed() < Duration::from_secs(10), "not played");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        std::fs::read_to_string(&played).unwrap(),
        "canberra-gtk-play -f /a sound.oga\n"
    );
}

#[test]
fn without_a_player_it_says_what_to_install() {
    let message =
        "claude-focus: no sound player found (install pipewire-bin or pulseaudio-utils)\n";
    assert_eq!(
        Home::new("none").play("/a.oga"),
        (false, String::new(), message.into())
    );
}
