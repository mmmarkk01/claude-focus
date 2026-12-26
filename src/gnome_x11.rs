//! Raising windows on GNOME with X11 while our extension isn't running: this
//! GNOME Shell can't load it, or hasn't yet. The Shell is the window manager
//! there, so it can be asked like any other.

use anyhow::Result;

use crate::border::Flash;
use crate::dbus;
use crate::windows::{Desktop, Window};
use crate::x11::X11;

pub struct GnomeOnX11 {
    x11: X11,
    /// Whether the overview is open. It covers all windows, which X11 can't tell.
    in_overview: bool,
}

impl Desktop for GnomeOnX11 {
    const NAME: &'static str = X11::NAME;
    type Id = <X11 as Desktop>::Id;

    fn connect() -> Result<Self> {
        Ok(Self {
            x11: X11::connect()?,
            in_overview: dbus::is_overview_open(),
        })
    }

    fn windows(&mut self) -> Result<Vec<Window<Self::Id>>> {
        let mut windows = self.x11.windows()?;
        for window in &mut windows {
            window.focused &= !self.in_overview;
        }
        Ok(windows)
    }

    fn raise(&mut self, id: &Self::Id) -> Result<()> {
        // The Shell ignores the request while the overview is open.
        if self.in_overview {
            dbus::close_overview()?;
        }
        self.x11.raise(id)
    }

    fn flash(&mut self, id: &Self::Id, flash: Flash) -> Result<()> {
        self.x11.flash(id, flash)
    }
}
