//! Raising windows on X11, whatever the desktop. The window manager keeps the
//! list of windows and raises one on request, as the EWMH standard describes:
//! <https://specifications.freedesktop.org/wm-spec/latest/>. We draw the border
//! around it ourselves.

use anyhow::{ensure, Context, Result};
use x11rb::connection::Connection;
use x11rb::cookie::Cookie;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    self, AtomEnum, ClientMessageEvent, ClipOrdering, ConfigureWindowAux, ConnectionExt,
    CreateWindowAux, EventMask, GetPropertyReply, MapState, StackMode, WindowClass,
};
use x11rb::rust_connection::RustConnection;

use crate::border::{self, Border, Flash, Rect};
use crate::windows::{Desktop, Window};

/// What `_NET_WM_DESKTOP` is for a window that is on all of them.
const ON_ALL_DESKTOPS: u32 = u32::MAX;

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        _GTK_FRAME_EXTENTS,
        _NET_ACTIVE_WINDOW,
        _NET_CLIENT_LIST,
        _NET_CLIENT_LIST_STACKING,
        _NET_CURRENT_DESKTOP,
        _NET_FRAME_EXTENTS,
        _NET_SUPPORTED,
        _NET_WM_DESKTOP,
        _NET_WM_NAME,
        _NET_WM_PID,
        _NET_WORKAREA,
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

    /// The outermost frame that the window manager has put around `window`, or
    /// `window` itself without any.
    fn frame_of(&self, window: xproto::Window) -> Result<xproto::Window> {
        let mut frame = window;
        loop {
            let parent = self.x.query_tree(frame)?.reply()?.parent;
            if parent == self.root || parent == x11rb::NONE {
                return Ok(frame);
            }
            frame = parent;
        }
    }

    /// Where a window is on the screen, without anything around it.
    fn rect(&self, window: xproto::Window) -> Result<Rect> {
        let size = self.x.get_geometry(window)?;
        let place = self.x.translate_coordinates(window, self.root, 0, 0)?;
        let (size, place) = (size.reply()?, place.reply()?);
        Ok(Rect {
            x: place.dst_x.into(),
            y: place.dst_y.into(),
            width: size.width.into(),
            height: size.height.into(),
        })
    }

    /// Where a window is on the screen, for who looks at it: with its title bar,
    /// but without what is around it that can't be seen, or is only a shadow.
    fn visible_frame(&self, window: xproto::Window) -> Result<Rect> {
        // How far these go, on each side.
        let around = self.numbers(window, self.atoms._NET_FRAME_EXTENTS)?;
        let shadow = self.numbers(window, self.atoms._GTK_FRAME_EXTENTS)?;
        // i3 doesn't tell, but all of its frame can be seen.
        let is_told = !(around.is_empty() && shadow.is_empty());
        let mut rect = self.rect(if is_told {
            window
        } else {
            self.frame_of(window)?
        })?;
        for (sides, sign) in [(around, 1), (shadow, -1)] {
            if let [left, right, top, bottom] = sides[..] {
                let [left, right, top, bottom] =
                    [left, right, top, bottom].map(|n| sign * n as i32);
                rect.x -= left;
                rect.y -= top;
                rect.width += left + right;
                rect.height += top + bottom;
            }
        }
        Ok(rect)
    }

    /// Whether something on top of `window` hides all of it. A lock screen does,
    /// and then the window manager still calls the window active.
    fn is_hidden(&self, window: xproto::Window) -> Result<bool> {
        let frame = self.frame_of(window)?;
        let (place, screen) = (self.rect(window)?, self.rect(self.root)?);
        // The part of it that is on the screen.
        let (left, right) = (place.x.max(0), place.right().min(screen.width));
        let (top, bottom) = (place.y.max(0), place.bottom().min(screen.height));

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

    fn flash(&mut self, id: &xproto::Window, flash: Flash) -> Result<()> {
        border::start(id, flash)
    }
}

/// The border around a window: a window for each of its lines, which the window
/// manager leaves alone. The server removes them when we exit.
pub struct X11Border {
    x11: X11,
    window: xproto::Window,
    width: u8,
    lines: Vec<xproto::Window>,
    /// Its place, if it's on the screen.
    shown: Option<Rect>,
}

impl X11Border {
    pub fn new(window: xproto::Window, flash: Flash) -> Result<Self> {
        let x11 = X11::connect()?;
        let x = &x11.x;
        let screen = x.setup().roots.iter().find(|s| s.root == x11.root);
        let colormap = screen.context("no screen")?.default_colormap;
        // Each part is a byte there, and 2 here.
        let [_, red, green, blue] = flash.color.0.to_be_bytes().map(|c| u16::from(c) * 0x101);
        let color = x.alloc_color(colormap, red, green, blue)?.reply()?.pixel;
        let values = CreateWindowAux::new()
            .override_redirect(1)
            .background_pixel(color);
        let add_line = |_| {
            let line = x.generate_id()?;
            let (depth, class) = (x11rb::COPY_DEPTH_FROM_PARENT, WindowClass::INPUT_OUTPUT);
            let visual = x11rb::COPY_FROM_PARENT;
            x.create_window(depth, line, x11.root, 0, 0, 1, 1, 0, class, visual, &values)?
                .check()?;
            // Clicks go through it: no part of it takes them.
            let (set, input, order) = (shape::SO::SET, shape::SK::INPUT, ClipOrdering::UNSORTED);
            x.shape_rectangles(set, input, order, line, 0, 0, &[])?
                .check()?;
            Ok(line)
        };
        let lines = (0..4).map(add_line).collect::<Result<_>>()?;
        Ok(Self {
            x11,
            window,
            width: flash.width,
            lines,
            shown: None,
        })
    }

    /// Where the border goes. `None` while the window is out of sight.
    fn place(&self) -> Result<Option<Rect>> {
        let Self { x11, window, .. } = self;
        let (root, atoms) = (x11.root, &x11.atoms);
        // Some window managers leave the windows of the other desktops there, and
        // only don't draw them.
        let desktop = x11.numbers(*window, atoms._NET_WM_DESKTOP)?;
        let current = x11.numbers(root, atoms._NET_CURRENT_DESKTOP)?;
        let is_here = desktop.is_empty() || desktop == [ON_ALL_DESKTOPS] || desktop == current;
        let attributes = x11.x.get_window_attributes(*window)?.reply()?;
        if !is_here || attributes.map_state != MapState::VIEWABLE || x11.is_hidden(*window)? {
            return Ok(None);
        }

        let frame = x11.visible_frame(*window)?;
        // Some window managers keep the border on top of everything. So not when
        // the user goes to a window in front of this one.
        let active = x11.numbers(root, atoms._NET_ACTIVE_WINDOW)?;
        let stack = x11.numbers(root, atoms._NET_CLIENT_LIST_STACKING)?;
        let mut above = stack.iter().skip_while(|w| *w != window).skip(1);
        if let Some(active) = above.find(|w| active.contains(w)) {
            if x11.visible_frame(*active)?.overlaps(&frame) {
                return Ok(None);
            }
        }

        // One for each desktop.
        let areas = x11.numbers(root, atoms._NET_WORKAREA)?;
        let current = current.first().map_or(0, |n| *n as usize);
        let area = match areas.as_chunks::<4>().0.get(current) {
            Some(area) => Rect {
                x: area[0] as i32,
                y: area[1] as i32,
                width: area[2] as i32,
                height: area[3] as i32,
            },
            // i3 doesn't tell what its bar covers, so stay inside the window.
            None => frame,
        };
        Ok(Some(border::around(frame, area, self.width)))
    }
}

impl Border for X11Border {
    fn follow(&mut self) -> Result<()> {
        let place = self.place()?;
        let x = &self.x11.x;
        let Some(rect) = place else {
            if self.shown.take().is_some() {
                for line in &self.lines {
                    x.unmap_window(*line)?;
                }
                x.flush()?;
            }
            return Ok(());
        };
        // Above all windows, because the next tile can lie over the edge of this
        // one. But not above what the window manager leaves alone too, such as a
        // lock screen.
        let stack = self.x11.atoms._NET_CLIENT_LIST_STACKING;
        let stack = self.x11.numbers(self.x11.root, stack)?;
        let highest = stack.last().and_then(|w| self.x11.frame_of(*w).ok());
        let highest = match highest {
            Some(frame) => frame,
            None => self.x11.frame_of(self.window)?,
        };
        for (line, part) in
            self.lines
                .iter()
                .zip(border::lines(rect.width, rect.height, self.width))
        {
            let values = ConfigureWindowAux::new()
                .x(rect.x + part.x)
                .y(rect.y + part.y)
                .width(part.width as u32)
                .height(part.height as u32)
                .sibling(highest)
                .stack_mode(StackMode::ABOVE);
            // The window manager can put another frame around it at any time.
            x.configure_window(*line, &values)?.ignore_error();
            if self.shown.is_none() {
                x.map_window(*line)?;
            }
        }
        x.flush()?;
        self.shown = place;
        Ok(())
    }
}
