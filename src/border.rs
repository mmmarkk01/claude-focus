//! The border that flashes around the window of an alert. GNOME's is in
//! extension/highlight.js, and KDE's in kwin_border.qml. On Sway and X11 we draw
//! it ourselves, in a process of its own that ends together with the border.

use std::fmt;
use std::str::FromStr;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, ensure, Error, Result};
use serde::Deserialize;

use crate::focus::Backend;
use crate::{subprocess, sway, x11};

/// The widest that `border_width` can be.
pub const MAX_WIDTH: u8 = 50;

/// The longest that a border flashes, also if `notification_timeout_ms` is more:
/// a banner may stay for minutes, but not something that blinks around a window.
pub const MAX_DURATION_MS: u32 = 60_000;

/// `0xRRGGBB`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color(pub u32);

impl Default for Color {
    fn default() -> Self {
        Self(0x00_ff_41)
    }
}

/// `#rrggbb`. The `#` may be left out, as a shell takes it for a comment.
impl FromStr for Color {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        let digits = text.trim();
        let digits = digits.strip_prefix('#').unwrap_or(digits);
        let is_color = digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit());
        ensure!(is_color, "{text:?} isn't \"#rrggbb\"");
        Ok(Self(u32::from_str_radix(digits, 16)?))
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "#{:06x}", self.0)
    }
}

/// How the border looks, and how long it stays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Flash {
    pub duration_ms: u32,
    /// In pixels. 0 is no border.
    pub width: u8,
    pub color: Color,
}

impl Flash {
    /// The extension has the same default.
    pub fn duration(&self) -> Duration {
        let ms = match self.duration_ms {
            0 => 3000,
            ms => ms,
        };
        Duration::from_millis(ms.into())
    }
}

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

/// Where a border this wide goes around a window. On a side without room for it
/// in `area`, the part of the screen for windows, it goes just inside the window.
pub fn around(window: Rect, area: Rect, width: u8) -> Rect {
    let width = i32::from(width);
    let margin = |room| if room < width { 0 } else { width };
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

/// The four lines that make a border of this size. A window can be smaller than
/// they are wide.
pub fn lines(width: i32, height: i32, line_width: u8) -> [Rect; 4] {
    let thick = i32::from(line_width).min(width).min(height);
    let line = |x, y, width, height| Rect {
        x,
        y,
        width,
        height,
    };
    [
        line(0, 0, width, thick),
        line(0, height - thick, width, thick),
        line(0, 0, thick, height),
        line(width - thick, 0, thick, height),
    ]
}

/// A border on the screen.
pub trait Border {
    /// Put it where its window is now, or hide it together with that. Fails when
    /// the window has closed.
    fn follow(&mut self) -> Result<()>;
}

/// Leave a process behind that runs `show` for the window `id`.
pub fn start(id: impl fmt::Display, flash: Flash) -> Result<()> {
    let Flash {
        duration_ms,
        width,
        color,
    } = flash;
    let args = [
        "border".into(),
        id.to_string(),
        duration_ms.to_string(),
        width.to_string(),
        color.to_string(),
    ];
    subprocess::start_ourselves(&args, "")?;
    Ok(())
}

/// What `start` gave to the process, after `border`.
pub fn parse_args(args: &[String]) -> Option<(String, Flash)> {
    let [id, duration_ms, width, color] = args else {
        return None;
    };
    let flash = Flash {
        duration_ms: duration_ms.parse().ok()?,
        width: width.parse().ok()?,
        color: color.parse().ok()?,
    };
    Some((id.clone(), flash))
}

/// Show a border around the window `id`, until its time is over.
pub fn show(id: &str, flash: Flash) -> Result<()> {
    let end = Instant::now() + flash.duration();
    let mut border: Box<dyn Border> = match Backend::detect().map_err(|e| anyhow!(e))? {
        Backend::Sway => Box::new(sway::SwayBorder::new(id.parse()?, flash)?),
        // The extension draws its own, but isn't always there.
        Backend::X11 | Backend::GnomeShell { on_x11: true } => {
            Box::new(x11::X11Border::new(id.parse()?, flash)?)
        }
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
        assert_eq!(around(window, AREA, 3), rect(97, 97, 406, 306));
        assert_eq!(around(window, AREA, 20), rect(80, 80, 440, 340));
        // Just enough room, and not enough.
        let window = rect(3, 33, 994, 764);
        assert_eq!(around(window, AREA, 3), AREA);
        assert_eq!(around(window, AREA, 4), window);
    }

    #[test]
    fn it_goes_inside_where_there_is_no_room() {
        assert_eq!(around(AREA, AREA, 3), AREA);
        // The left half of the screen.
        let window = rect(0, 30, 500, 770);
        assert_eq!(around(window, AREA, 3), rect(0, 30, 503, 770));
        // Partly off the screen.
        let window = rect(800, 100, 400, 300);
        assert_eq!(around(window, AREA, 3), rect(797, 97, 403, 306));
    }

    #[test]
    fn its_lines_are_along_the_edges() {
        let expected = [
            rect(0, 0, 100, 3),
            rect(0, 47, 100, 3),
            rect(0, 0, 3, 50),
            rect(97, 0, 3, 50),
        ];
        assert_eq!(lines(100, 50, 3), expected);
        // No larger than the window.
        assert_eq!(lines(100, 20, 30)[1], rect(0, 0, 100, 20));
        assert_eq!(lines(100, 20, 30)[3], rect(80, 0, 20, 20));
    }

    #[test]
    fn a_color_is_six_digits() {
        for text in ["#ff8800", "FF8800", " #Ff8800 "] {
            let color: Color = text.parse().unwrap();
            assert_eq!(color, Color(0xff_88_00));
            assert_eq!(color.to_string(), "#ff8800");
        }
        assert_eq!(Color::default().to_string(), "#00ff41");
        for bad in ["", "#", "#f80", "#ff88001", "##ff880", "+ff880", "orange"] {
            let error = bad.parse::<Color>().unwrap_err().to_string();
            assert_eq!(error, format!("{bad:?} isn't \"#rrggbb\""));
        }
    }
}
