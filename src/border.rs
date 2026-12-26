//! The border that flashes around the window of an alert. GNOME's is in
//! extension/highlight.js, and KDE's in kwin_border.qml. On Sway and X11 we draw
//! it ourselves, in a process of its own that ends together with the border.

use std::fmt::Display;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use serde::Deserialize;

use crate::focus::Backend;
use crate::{subprocess, sway, x11};

// The same as in extension/highlight.js.
pub const WIDTH: i32 = 3;
pub const COLOR: u32 = 0x00_ff_41;

/// How often to look where the window is now.
const TICK: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub fn right(&self) -> i32 {
        self.x + self.width
    }

    pub fn bottom(&self) -> i32 {
        self.y + self.height
    }

    pub fn overlaps(&self, other: &Self) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }
}

/// Where the border around a window goes. On a side without room for it in
/// `area`, the part of the screen for windows, it goes just inside the window.
pub fn around(window: Rect, area: Rect) -> Rect {
    let margin = |room| if room < WIDTH { 0 } else { WIDTH };
    let left = margin(window.x - area.x);
    let top = margin(window.y - area.y);
    let right = margin(area.right() - window.right());
    let bottom = margin(area.bottom() - window.bottom());
    Rect {
        x: window.x - left,
        y: window.y - top,
        width: left + window.width + right,
        height: top + window.height + bottom,
    }
}

/// The four lines that make a border of this size.
pub fn lines(width: i32, height: i32) -> [Rect; 4] {
    let line = |x, y, width, height| Rect {
        x,
        y,
        width,
        height,
    };
    [
        line(0, 0, width, WIDTH),
        line(0, height - WIDTH, width, WIDTH),
        line(0, 0, WIDTH, height),
        line(width - WIDTH, 0, WIDTH, height),
    ]
}

/// A border on the screen.
pub trait Border {
    /// Put it where its window is now, or hide it together with that. Fails when
    /// the window has closed.
    fn follow(&mut self) -> Result<()>;
}

/// Leave a process behind that runs `show` for the window `id`.
pub fn start(id: impl Display, duration: Duration) -> Result<()> {
    let args = ["border", &id.to_string(), &duration.as_millis().to_string()];
    subprocess::start_ourselves(&args.map(String::from), "")?;
    Ok(())
}

/// Show a border around the window `id` for `duration`.
pub fn show(id: &str, duration: Duration) -> Result<()> {
    let end = Instant::now() + duration;
    let mut border: Box<dyn Border> = match Backend::detect().map_err(|e| anyhow!(e))? {
        Backend::Sway => Box::new(sway::SwayBorder::new(id.parse()?)?),
        Backend::X11 => Box::new(x11::X11Border::new(id.parse()?)?),
        other => bail!("{other:?} draws the border itself"),
    };
    while Instant::now() < end {
        border.follow()?;
        std::thread::sleep(TICK);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn rect(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    /// Below a bar of 30 pixels.
    const AREA: Rect = rect(0, 30, 1000, 770);

    #[test]
    fn it_goes_around_the_window() {
        let window = rect(100, 100, 400, 300);
        assert_eq!(around(window, AREA), rect(97, 97, 406, 306));
        // Just enough room.
        let window = rect(3, 33, 994, 764);
        assert_eq!(around(window, AREA), AREA);
    }

    #[test]
    fn it_goes_inside_where_there_is_no_room() {
        assert_eq!(around(AREA, AREA), AREA);
        // The left half of the screen.
        let window = rect(0, 30, 500, 770);
        assert_eq!(around(window, AREA), rect(0, 30, 503, 770));
        // Partly off the screen.
        let window = rect(800, 100, 400, 300);
        assert_eq!(around(window, AREA), rect(797, 97, 403, 306));
    }

    #[test]
    fn its_lines_are_along_the_edges() {
        let expected = [
            rect(0, 0, 100, 3),
            rect(0, 47, 100, 3),
            rect(0, 0, 3, 50),
            rect(97, 0, 3, 50),
        ];
        assert_eq!(lines(100, 50), expected);
    }
}
