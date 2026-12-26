//! Raising windows on X11, whatever the desktop. The window manager keeps the
//! list of windows and raises one on request, as the EWMH standard describes:
//! <https://specifications.freedesktop.org/wm-spec/latest/>.

use anyhow::{ensure, Context, Result};
use x11rb::connection::Connection;
use x11rb::cookie::Cookie;
use x11rb::protocol::xproto::{
    self, AtomEnum, ClientMessageEvent, ConnectionExt, EventMask, GetPropertyReply, MapState,
    WindowClass,
};
use x11rb::rust_connection::RustConnection;

use crate::windows::{Desktop, Window};

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        _NET_ACTIVE_WINDOW,
        _NET_CLIENT_LIST,
        _NET_CLIENT_LIST_STACKING,
        _NET_CURRENT_DESKTOP,
        _NET_SUPPORTED,
        _NET_WM_DESKTOP,
        _NET_WM_NAME,
        _NET_WM_PID,
    }
}

pub struct X11 {
    x: RustConnection,
    root: xproto::Window,
    atoms: Atoms,
}

impl X11 {
    fn ask(
        &self,
        window: xproto::Window,
        property: impl Into<u32>,
    ) -> Result<Cookie<'_, RustConnection, GetPropertyReply>> {
        // The length counts for 4 bytes: up to 256 KB, far more than any of these.
        let any = AtomEnum::ANY;
        Ok(self
            .x
            .get_property(false, window, property, any, 0, 1 << 16)?)
    }

    /// The numbers in a property. None at all if the window doesn't have it.
    fn numbers(&self, window: xproto::Window, property: u32) -> Result<Vec<u32>> {
        let reply = self.ask(window, property)?.reply()?;
        Ok(reply.value32().map(Iterator::collect).unwrap_or_default())
    }

    /// Whether something on top of `window` hides all of it. A lock screen does,
    /// and then the window manager still calls the window active.
    fn is_hidden(&self, window: xproto::Window) -> Result<bool> {
        // The window manager may have put it in a frame, or in more than one.
        let mut frame = window;
        loop {
            let parent = self.x.query_tree(frame)?.reply()?.parent;
            if parent == self.root || parent == x11rb::NONE {
                break;
            }
            frame = parent;
        }
        let size = self.x.get_geometry(window)?;
        let place = self.x.translate_coordinates(window, self.root, 0, 0)?;
        let screen = self.x.get_geometry(self.root)?;
        let (size, place, screen) = (size.reply()?, place.reply()?, screen.reply()?);
        // The part of it that is on the screen.
        let span = |start: i16, length: u16, end: u16| {
            let start = i32::from(start);
            (start.max(0), (start + i32::from(length)).min(end.into()))
        };
        let (left, right) = span(place.dst_x, size.width, screen.width);
        let (top, bottom) = span(place.dst_y, size.height, screen.height);

        // The lowest first.
        let all = self.x.query_tree(self.root)?.reply()?.children;
        let mut above = Vec::new();
        for id in all.into_iter().skip_while(|id| *id != frame).skip(1) {
            above.push((self.x.get_window_attributes(id)?, self.x.get_geometry(id)?));
        }
        Ok(above.into_iter().any(|(attributes, geometry)| {
            // One that has just closed gives errors.
            let (Ok(attributes), Ok(g)) = (attributes.reply(), geometry.reply()) else {
                return false;
            };
            let border = 2 * i32::from(g.border_width);
            let (x, y) = (i32::from(g.x), i32::from(g.y));
            attributes.map_state == MapState::VIEWABLE
                && attributes.class == WindowClass::INPUT_OUTPUT
                && x <= left
                && y <= top
                && x + i32::from(g.width) + border >= right
                && y + i32::from(g.height) + border >= bottom
        }))
    }

    /// Ask the window manager something about `window`.
    fn send(&self, window: xproto::Window, request: u32, data: [u32; 5]) -> Result<()> {
        let event = ClientMessageEvent::new(32, window, request, data);
        let to_window_manager = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        self.x
            .send_event(false, self.root, to_window_manager, event)?
            .check()?;
        Ok(())
    }
}

impl Desktop for X11 {
    const NAME: &'static str = "X11";
    type Id = xproto::Window;

    fn connect() -> Result<Self> {
        let (x, screen) = x11rb::connect(None).context("can't connect to the X server")?;
        let root = x.setup().roots[screen].root;
        let atoms = Atoms::new(&x)?.reply()?;
        let this = Self { x, root, atoms };
        ensure!(
            this.numbers(root, atoms._NET_SUPPORTED)?
                .contains(&atoms._NET_ACTIVE_WINDOW),
            "there is no window manager that raises windows on request (with _NET_ACTIVE_WINDOW)"
        );
        Ok(this)
    }

    fn windows(&mut self) -> Result<Vec<Window<xproto::Window>>> {
        // The lowest first, or else the oldest.
        let mut ids = self.numbers(self.root, self.atoms._NET_CLIENT_LIST_STACKING)?;
        if ids.is_empty() {
            ids = self.numbers(self.root, self.atoms._NET_CLIENT_LIST)?;
        }
        let active = self.numbers(self.root, self.atoms._NET_ACTIVE_WINDOW)?;
        let active = active.first().copied();
        let is_hidden = active.is_some_and(|id| self.is_hidden(id).unwrap_or(false));

        // Send all the questions before reading an answer, to wait only once.
        let mut asked = Vec::new();
        for id in ids.into_iter().rev() {
            asked.push((
                id,
                self.ask(id, self.atoms._NET_WM_NAME)?,
                self.ask(id, AtomEnum::WM_NAME)?,
                self.ask(id, self.atoms._NET_WM_PID)?,
            ));
        }
        // A window that has just closed gives errors. It then matches nothing.
        let title = |reply: GetPropertyReply| String::from_utf8_lossy(&reply.value).into_owned();
        let mut windows: Vec<_> = asked
            .into_iter()
            .map(|(id, name, old_name, pid)| {
                let name = name.reply().map(title).unwrap_or_default();
                let old_name = old_name.reply().map(title).unwrap_or_default();
                Window {
                    id,
                    title: if name.is_empty() { old_name } else { name },
                    pid: pid.reply().ok().and_then(|reply| reply.value32()?.next()),
                    focused: Some(id) == active && !is_hidden,
                }
            })
            .collect();
        // It isn't always on top.
        windows.sort_by_key(|w| Some(w.id) != active);
        Ok(windows)
    }

    fn raise(&mut self, id: &xproto::Window) -> Result<()> {
        // "From a pager": the window manager then does it without judging whether
        // the user wants it, as it may for a program that raises itself.
        const SOURCE: u32 = 2;
        const NOW: u32 = x11rb::CURRENT_TIME;
        const ON_ALL_DESKTOPS: u32 = u32::MAX;
        // Not every window manager goes to the window's desktop: Openbox and
        // Metacity stay, and Xfwm4 moves the window here.
        let desktop = self.numbers(*id, self.atoms._NET_WM_DESKTOP)?;
        let current = self.numbers(self.root, self.atoms._NET_CURRENT_DESKTOP)?;
        match desktop.first() {
            Some(&there) if there != ON_ALL_DESKTOPS && desktop != current => {
                let request = self.atoms._NET_CURRENT_DESKTOP;
                self.send(self.root, request, [there, NOW, 0, 0, 0])?;
            }
            _ => {}
        }
        self.send(*id, self.atoms._NET_ACTIVE_WINDOW, [SOURCE, NOW, 0, 0, 0])
    }
}
