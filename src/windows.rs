//! Raising the session's window on a desktop that tells any program which
//! windows there are, and shows the one that a program asks for. GNOME Shell does
//! neither on Wayland, hence the extension.

use std::marker::PhantomData;

use anyhow::{anyhow, Result};

use crate::border::Flash;
use crate::debug_log::debug;
use crate::focus::{FocusOutcome, FocusTarget, Focuser};
use crate::time_limit::{ask, within, DOCTOR_LIMIT};

/// A window, as the desktop describes it.
#[derive(Debug)]
pub struct Window<Id> {
    pub id: Id,
    pub title: String,
    /// The process that it belongs to, if the desktop knows.
    pub pid: Option<u32>,
    /// Whether it gets what the user types.
    pub focused: bool,
}

/// A desktop, or the program that manages its windows.
pub trait Desktop: Sized + 'static {
    /// For messages to the user.
    const NAME: &'static str;

    type Id;

    fn connect() -> Result<Self>;

    /// All of its windows, also the ones out of sight. The most recently used
    /// first, as far as it tells.
    fn windows(&mut self) -> Result<Vec<Window<Self::Id>>>;

    /// Bring a window in front and focus it, also if it's minimized or on
    /// another workspace.
    fn raise(&mut self, id: &Self::Id) -> Result<()>;

    /// Show a border around a window, and remove it when its time is over.
    /// Doesn't wait for that.
    fn flash(&mut self, id: &Self::Id, flash: Flash) -> Result<()>;
}

/// The window that the target is in, and whether that's certain: only a title
/// says which session a window is showing. Same rules as `resolveWindow` in
/// extension/windowMatch.js, except that only the extension remembers in which
/// window a session was last typed in.
fn find<'a, Id>(windows: &'a [Window<Id>], target: &FocusTarget) -> Option<(&'a Window<Id>, bool)> {
    if let Some(marker) = &target.session_marker {
        let mut tagged = windows.iter().filter(|w| w.title.contains(marker));
        if let Some(window) = tagged.next() {
            // Another one with this marker may have kept it from a session that
            // was resumed elsewhere. Which is which, nobody knows.
            return Some((window, tagged.next().is_none()));
        }
    }
    let pid = target.pid?;
    let window = windows.iter().find(|w| w.pid == Some(pid))?;
    Some((window, false))
}

/// What `Focuser::focus` does.
pub fn raise_target<D: Desktop>(desktop: &mut D, target: &FocusTarget) -> Result<FocusOutcome> {
    let windows = desktop.windows()?;
    Ok(match find(&windows, target) {
        None => FocusOutcome::NotFound,
        Some((window, true)) if window.focused => FocusOutcome::AlreadyFocused,
        Some((window, _)) => {
            if !window.focused {
                desktop.raise(&window.id)?;
                if target.flash.width > 0 {
                    // The window is what matters.
                    if let Err(e) = desktop.flash(&window.id, target.flash) {
                        debug!("can't show a border around the window: {e:#}");
                    }
                }
            }
            FocusOutcome::Raised
        }
    })
}

/// What `Focuser::is_focused` tells.
pub fn is_target_focused<D: Desktop>(desktop: &mut D, target: &FocusTarget) -> Result<bool> {
    let windows = desktop.windows()?;
    Ok(find(&windows, target).is_some_and(|(window, certain)| certain && window.focused))
}

/// Focus backend for a `Desktop`.
pub struct WindowFocuser<D>(PhantomData<D>);

impl<D> WindowFocuser<D> {
    pub fn new() -> Self {
        Self(PhantomData)
    }
}

impl<D: Desktop> Focuser for WindowFocuser<D> {
    fn focus(&self, target: &FocusTarget) -> FocusOutcome {
        if !target.is_known() {
            return FocusOutcome::NotFound;
        }
        let target = target.clone();
        ask(D::NAME, move || raise_target(&mut D::connect()?, &target))
            .unwrap_or(FocusOutcome::Unavailable(D::NAME))
    }

    fn is_focused(&self, target: &FocusTarget) -> bool {
        let target = target.clone();
        ask(D::NAME, move || {
            is_target_focused(&mut D::connect()?, &target)
        })
        .unwrap_or(false)
    }
}

/// Whether the desktop answers, for `doctor`.
pub fn check<D: Desktop>() -> Result<()> {
    within(DOCTOR_LIMIT, || D::connect()?.windows().map(drop))
        .unwrap_or_else(|| Err(anyhow!("no answer within {DOCTOR_LIMIT:?}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::border::Color;

    /// A desktop with these windows, which notes what it raises, and where it
    /// shows a border.
    struct Fake {
        windows: Vec<(&'static str, u32, bool)>,
        raised: Vec<usize>,
        flashed: Vec<(usize, Flash)>,
    }

    impl Desktop for Fake {
        const NAME: &'static str = "a fake desktop";
        type Id = usize;

        fn connect() -> Result<Self> {
            anyhow::bail!("not needed")
        }

        fn windows(&mut self) -> Result<Vec<Window<usize>>> {
            let window = |(id, &(title, pid, focused)): (usize, &(&str, u32, bool))| Window {
                id,
                title: title.to_string(),
                pid: Some(pid),
                focused,
            };
            Ok(self.windows.iter().enumerate().map(window).collect())
        }

        fn raise(&mut self, id: &usize) -> Result<()> {
            self.raised.push(*id);
            Ok(())
        }

        fn flash(&mut self, id: &usize, flash: Flash) -> Result<()> {
            self.flashed.push((*id, flash));
            anyhow::bail!("which doesn't matter")
        }
    }

    /// What asking for session `[cf:a]` in process 7 does with these windows:
    /// the outcome, and which window it raises.
    fn ask_for(windows: &[(&'static str, u32, bool)]) -> (FocusOutcome, Option<usize>) {
        let ask = |width| {
            let mut desktop = Fake {
                windows: windows.to_vec(),
                raised: Vec::new(),
                flashed: Vec::new(),
            };
            let flash = Flash {
                duration_ms: 500,
                width,
                color: Color(0xff_88_00),
            };
            let target = FocusTarget {
                pid: Some(7),
                session_marker: Some("[cf:a]".into()),
                flash,
            };
            let outcome = raise_target(&mut desktop, &target).unwrap();
            assert!(desktop.raised.len() <= 1);
            // The border is only for a window that wasn't in front yet, and only
            // if it is to have one.
            let raised = desktop.raised.iter().filter(|_| width > 0);
            let expected: Vec<_> = raised.map(|id| (*id, flash)).collect();
            assert_eq!(desktop.flashed, expected);
            (outcome, desktop.raised.pop())
        };
        let answer = ask(2);
        assert_eq!(ask(0), answer);
        answer
    }

    #[test]
    fn the_marker_wins_over_the_process() {
        let windows = [("x", 7, false), ("y [cf:a]", 8, false)];
        assert_eq!(ask_for(&windows), (FocusOutcome::Raised, Some(1)));
        let windows = [("x", 7, true), ("y [cf:a]", 8, false)];
        assert_eq!(ask_for(&windows), (FocusOutcome::Raised, Some(1)));
    }

    #[test]
    fn without_the_marker_the_last_used_window_of_the_process_is_the_guess() {
        let windows = [("z", 9, false), ("x [cf:b]", 7, false), ("y", 7, false)];
        assert_eq!(ask_for(&windows), (FocusOutcome::Raised, Some(1)));
        assert_eq!(ask_for(&[("z", 9, true)]), (FocusOutcome::NotFound, None));
    }

    #[test]
    fn only_a_certain_match_is_already_focused() {
        let focused = ("y [cf:a]", 7, true);
        assert_eq!(ask_for(&[focused]), (FocusOutcome::AlreadyFocused, None));
        // It may show another tab, or have kept the title of an older session.
        assert_eq!(ask_for(&[("y", 7, true)]), (FocusOutcome::Raised, None));
        let windows = [focused, ("x [cf:a]", 7, false)];
        assert_eq!(ask_for(&windows), (FocusOutcome::Raised, None));
    }
}
