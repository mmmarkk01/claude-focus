//! The focus abstraction: a backend-agnostic way to raise the window a Claude
//! session lives in, and which backend this desktop needs. Everything here that
//! is pure is unit tested. The one that talks to the GNOME extension lives in
//! `dbus.rs`, the others in `windows.rs`.

use std::ffi::{c_char, c_int, CString, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use crate::border::Flash;
use crate::dbus::GnomeShellFocuser;
use crate::kwin::KWin;
use crate::sway::{self, Sway};
use crate::windows::WindowFocuser;
use crate::x11::X11;

/// What `Focuser::focus` is asked to act on. `pid` is best-effort (gnome-terminal
/// shares one server PID across windows, so it is only a fallback); `session_marker`
/// is what the hooks put in the title (see `title.rs`). The extension also uses it to
/// look up the window that the session was last typed in. A border flashes
/// around the window.
#[derive(Debug, Clone)]
pub struct FocusTarget {
    pub pid: Option<u32>,
    pub session_marker: Option<String>,
    pub flash: Flash,
}

impl FocusTarget {
    /// Whether there is anything to find the window by. There isn't when Claude
    /// Code sent no session id and runs in a terminal that we don't know.
    pub fn is_known(&self) -> bool {
        self.pid.is_some() || self.session_marker.is_some()
    }
}

/// The result of a focus attempt. Drives 4.3b notify-suppression.
#[derive(Debug, PartialEq, Eq)]
pub enum FocusOutcome {
    /// A window was found and raised/highlighted, or was already focused but
    /// only matched by a guess, so it may not be showing the session.
    Raised,
    /// The window showing the session, going by its title marker, was already
    /// focused (4.3a no-op'd it).
    AlreadyFocused,
    /// The backend ran but matched no window, or there is nothing to find it by.
    NotFound,
    /// The backend with this name was asked, but the call failed/timed out.
    Unavailable(&'static str),
    /// There is no backend to ask here, so nothing was tried. Holds what is
    /// missing, from `Backend::detect`.
    NotAsked(String),
}

pub trait Focuser {
    /// Request focus and wait for the outcome, for a limited time.
    fn focus(&self, target: &FocusTarget) -> FocusOutcome;

    /// Whether the window that shows the session, going by its title marker, is
    /// focused. Doesn't raise it, unless a backend can't tell any other way.
    fn is_focused(&self, target: &FocusTarget) -> bool;
}

/// Derive the per-window marker from a Claude `session_id`: the first 8 chars
/// wrapped as `[cf:<id8>]`. `None` for an empty id (then matching uses the PID
/// fallback). The bracketed form is what both the title and the matcher use, so
/// substring matching can't collide with bare hex elsewhere in a title. Control
/// characters are left out, because the title is set with an escape sequence.
pub fn session_marker(session_id: &str) -> Option<String> {
    let short: String = session_id
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(8)
        .collect();
    (!short.is_empty()).then(|| format!("[cf:{short}]"))
}

/// The desktop's name from `XDG_CURRENT_DESKTOP`, e.g. `ubuntu:GNOME`.
pub fn current_desktop() -> Option<String> {
    std::env::var("XDG_CURRENT_DESKTOP").ok()
}

/// Whether `current_desktop` runs GNOME Shell, which needs the extension. Budgie
/// (`Budgie:GNOME`) and GNOME Flashback (`GNOME-Flashback:GNOME`) name GNOME too,
/// but have a shell of their own that can't load the extension. It works on both
/// Wayland and X11, so we gate on the desktop, not the session type.
fn is_gnome(current_desktop: Option<&str>) -> bool {
    current_desktop.is_some_and(|d| {
        let d = d.to_ascii_lowercase();
        d.contains("gnome") && !d.contains("budgie") && !d.contains("gnome-flashback")
    })
}

/// What raises a window on this desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    /// Our extension in GNOME Shell. On X11, its window manager can do without.
    GnomeShell {
        on_x11: bool,
    },
    Sway,
    /// KDE Plasma on Wayland.
    KWin,
    /// The window manager of any other desktop on X11.
    X11,
}

impl Backend {
    /// The one to use here. Without any, what is missing for auto-focus.
    pub fn detect() -> Result<Self, String> {
        Self::pick(|name| std::env::var(name).ok().filter(|v| !v.is_empty()))
    }

    /// `detect` in an environment where `get` returns the variables that are set.
    /// The preflight in scripts/install.sh has the same tests.
    fn pick(get: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let desktop = get("XDG_CURRENT_DESKTOP");
        // DISPLAY is there on Wayland too, for older programs. Only their windows can
        // be seen through it.
        let on_wayland = get("WAYLAND_DISPLAY").is_some();
        let on_x11 = !on_wayland && get("DISPLAY").is_some();
        let is_kde = |d: &str| d.split(':').any(|name| name.eq_ignore_ascii_case("KDE"));
        if is_gnome(desktop.as_deref()) {
            Ok(Self::GnomeShell { on_x11 })
        // Sway doesn't set XDG_CURRENT_DESKTOP.
        } else if get(sway::SOCKET).is_some() {
            Ok(Self::Sway)
        } else if on_wayland {
            if desktop.as_deref().is_some_and(is_kde) {
                return Ok(Self::KWin);
            }
            let found = desktop.map_or_else(|| "isn't set".into(), |d| format!("is \"{d}\""));
            Err(format!(
                "on Wayland it needs GNOME, KDE Plasma or Sway, and XDG_CURRENT_DESKTOP {found}"
            ))
        } else if on_x11 {
            Ok(Self::X11)
        } else {
            Err("it needs a desktop, and neither WAYLAND_DISPLAY nor DISPLAY is set".into())
        }
    }

    fn focuser(self) -> Box<dyn Focuser> {
        match self {
            Self::GnomeShell { on_x11 } => Box::new(GnomeShellFocuser { on_x11 }),
            Self::Sway => Box::new(WindowFocuser::<Sway>::new()),
            Self::KWin => Box::new(WindowFocuser::<KWin>::new()),
            Self::X11 => Box::new(WindowFocuser::<X11>::new()),
        }
    }
}

/// 4.3b: suppress the banner+sound when the target window is already focused —
/// but never when `force` (the `test` subcommand), which must always alert.
pub fn focus_suppresses_notify(outcome: &FocusOutcome, force: bool) -> bool {
    !force && *outcome == FocusOutcome::AlreadyFocused
}

/// Fallback backend: no compositor integration available, for the reason it
/// holds. Still lets the caller notify; never calls anything.
pub struct NoopFocuser(String);

impl Focuser for NoopFocuser {
    fn focus(&self, _target: &FocusTarget) -> FocusOutcome {
        FocusOutcome::NotAsked(self.0.clone())
    }

    fn is_focused(&self, _target: &FocusTarget) -> bool {
        false
    }
}

/// Whether `$PATH` has a file named `cmd` that we may run. A pure filesystem scan
/// (no subprocess).
pub fn on_path(cmd: &str) -> bool {
    on_path_in(cmd, std::env::var_os("PATH").as_deref())
}

/// `on_path` for a given `$PATH`. Unset means the folders the release build
/// (static musl) then searches when it starts a program.
fn on_path_in(cmd: &str, path: Option<&OsStr>) -> bool {
    let path = path.unwrap_or_else(|| OsStr::new("/usr/local/bin:/bin:/usr/bin"));
    std::env::split_paths(path).any(|dir| {
        let file = dir.join(cmd);
        file.is_file() && may_execute(&file)
    })
}

/// Whether the system lets this user execute `path`. The permission bits alone
/// don't say: they can allow it to others only.
fn may_execute(path: &Path) -> bool {
    extern "C" {
        fn access(path: *const c_char, mode: c_int) -> c_int;
    }
    const X_OK: c_int = 1;
    // SAFETY: `access` only reads the NUL-terminated string, which outlives the call.
    CString::new(path.as_os_str().as_bytes())
        .is_ok_and(|p| unsafe { access(p.as_ptr(), X_OK) } == 0)
}

/// The backend for this desktop, or else `NoopFocuser`, so that we never even
/// attempt a call into the void.
pub fn detect_focuser() -> Box<dyn Focuser> {
    match Backend::detect() {
        Ok(backend) => backend.focuser(),
        Err(missing) => Box::new(NoopFocuser(missing)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_takes_first_eight_chars() {
        assert_eq!(
            session_marker("50613d2b-7490-497a-965c-6992e1bc7d45").as_deref(),
            Some("[cf:50613d2b]")
        );
    }

    #[test]
    fn marker_none_for_empty_or_blank() {
        assert_eq!(session_marker(""), None);
        assert_eq!(session_marker("   "), None);
    }

    #[test]
    fn marker_has_no_control_characters() {
        assert_eq!(
            session_marker("a\u{1b}]\u{7}bc").as_deref(),
            Some("[cf:a]bc]")
        );
        assert_eq!(session_marker("\u{7}\u{1b}"), None);
    }

    #[test]
    fn marker_handles_short_ids() {
        assert_eq!(session_marker("abc").as_deref(), Some("[cf:abc]"));
    }

    #[test]
    fn only_a_desktop_with_gnome_shell_is_gnome() {
        for desktop in ["GNOME", "ubuntu:GNOME", "gnome", "GNOME-Classic:GNOME"] {
            assert!(is_gnome(Some(desktop)), "{desktop}");
        }
        for desktop in [
            Some("KDE"),
            Some("Budgie:GNOME"),
            Some("GNOME-Flashback:GNOME"),
            Some(""),
            None,
        ] {
            assert!(!is_gnome(desktop), "{desktop:?}");
        }
    }

    /// The backend with these environment variables.
    fn pick(env: &[(&str, &str)]) -> Result<Backend, String> {
        Backend::pick(|name| {
            let (_, value) = env.iter().find(|(set, _)| *set == name)?;
            Some((*value).to_string())
        })
    }

    #[test]
    fn each_desktop_has_its_backend() {
        const WAYLAND: (&str, &str) = ("WAYLAND_DISPLAY", "wayland-0");
        const X: (&str, &str) = ("DISPLAY", ":0");
        const DESKTOP: &str = "XDG_CURRENT_DESKTOP";
        // The extension works on Wayland and X11.
        for (display, on_x11) in [(&[WAYLAND, X][..], false), (&[X], true), (&[], false)] {
            let env = [&[(DESKTOP, "ubuntu:GNOME")], display].concat();
            assert_eq!(pick(&env), Ok(Backend::GnomeShell { on_x11 }));
        }
        for desktop in ["XFCE", "KDE", "Budgie:GNOME", "GNOME-Flashback:GNOME", "i3"] {
            assert_eq!(pick(&[(DESKTOP, desktop), X]), Ok(Backend::X11));
        }
        assert_eq!(pick(&[X]), Ok(Backend::X11));
        // Wayland desktops have a DISPLAY too.
        let sway = [("SWAYSOCK", "/run/sway.sock"), WAYLAND, X];
        assert_eq!(pick(&sway), Ok(Backend::Sway));
        assert_eq!(pick(&[(DESKTOP, "KDE"), WAYLAND, X]), Ok(Backend::KWin));
    }

    #[test]
    fn without_a_backend_it_says_what_is_missing() {
        const NEEDS: &str =
            "on Wayland it needs GNOME, KDE Plasma or Sway, and XDG_CURRENT_DESKTOP ";
        let wayland = [("WAYLAND_DISPLAY", "wayland-0"), ("DISPLAY", ":0")];
        assert_eq!(pick(&wayland), Err(format!("{NEEDS}isn't set")));
        let hyprland = [("XDG_CURRENT_DESKTOP", "Hyprland"), wayland[0], wayland[1]];
        assert_eq!(pick(&hyprland), Err(format!("{NEEDS}is \"Hyprland\"")));
        let no_desktop = pick(&[("XDG_CURRENT_DESKTOP", "KDE")]).unwrap_err();
        assert!(no_desktop.contains("neither"), "{no_desktop}");
    }

    #[test]
    fn path_lookup_wants_an_executable_file() {
        let root = Some(OsStr::new(env!("CARGO_MANIFEST_DIR")));
        assert!(on_path_in("scripts/install.sh", root));
        assert!(!on_path_in("Cargo.toml", root)); // not executable
        assert!(!on_path_in("src", root)); // a folder
        assert!(!on_path_in("no-such-program", root));
    }

    #[test]
    fn unset_path_searches_the_default_folders() {
        assert!(on_path_in("sh", None));
        assert!(!on_path_in("no-such-program", None));
    }

    #[test]
    fn empty_path_means_the_current_folder() {
        // Cargo runs unit tests from the package root.
        assert!(on_path_in("scripts/install.sh", Some(OsStr::new(""))));
        assert!(!on_path_in("sh", Some(OsStr::new(""))));
    }

    #[test]
    fn already_focused_suppresses_only_when_not_forced() {
        assert!(focus_suppresses_notify(
            &FocusOutcome::AlreadyFocused,
            false
        ));
        assert!(!focus_suppresses_notify(
            &FocusOutcome::AlreadyFocused,
            true
        )); // test/force
    }

    #[test]
    fn other_outcomes_never_suppress() {
        for o in [
            FocusOutcome::Raised,
            FocusOutcome::NotFound,
            FocusOutcome::Unavailable("Sway"),
            FocusOutcome::NotAsked("no GNOME".into()),
        ] {
            assert!(!focus_suppresses_notify(&o, false));
        }
    }

    #[test]
    fn noop_focuser_says_why_it_did_not_ask() {
        let t = FocusTarget {
            pid: Some(1),
            session_marker: None,
            flash: crate::config::Config::default().flash(),
        };
        let noop = NoopFocuser("no GNOME".into());
        assert_eq!(noop.focus(&t), FocusOutcome::NotAsked("no GNOME".into()));
        assert!(!noop.is_focused(&t));
    }
}
