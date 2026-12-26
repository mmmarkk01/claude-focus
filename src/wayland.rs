//! Just enough of Wayland to show a border on top of everything else. That takes
//! two dozen kinds of messages, written here by hand: the usual library would make
//! the program about 7% bigger. All of them are described at
//! <https://wayland.app/protocols/>.

use std::fs::File;
use std::io::{IoSlice, Read, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use rustix::fs::{memfd_create, MemfdFlags};
use rustix::net::{sendmsg, SendAncillaryBuffer, SendAncillaryMessage, SendFlags};

use crate::border::{self, Flash, Rect};
use crate::dirs;

/// Where the compositor listens: a path, or a name in `XDG_RUNTIME_DIR`.
const SOCKET: &str = "WAYLAND_DISPLAY";

/// How long the compositor gets to answer.
const LIMIT: Duration = Duration::from_secs(1);

const TOO_SHORT: &str = "a message is too short";

/// Both sides know each object by a number. This is the first, and always there.
const DISPLAY: u32 = 1;

/// The number of a request to an object, by the order in the protocol.
mod request {
    pub const DISPLAY_SYNC: u16 = 0;
    pub const DISPLAY_GET_REGISTRY: u16 = 1;
    pub const REGISTRY_BIND: u16 = 0;
    pub const COMPOSITOR_CREATE_SURFACE: u16 = 0;
    pub const COMPOSITOR_CREATE_REGION: u16 = 1;
    pub const SHM_CREATE_POOL: u16 = 0;
    pub const POOL_CREATE_BUFFER: u16 = 0;
    pub const POOL_DESTROY: u16 = 1;
    pub const BUFFER_DESTROY: u16 = 0;
    pub const REGION_DESTROY: u16 = 0;
    pub const SURFACE_DESTROY: u16 = 0;
    pub const SURFACE_ATTACH: u16 = 1;
    pub const SURFACE_DAMAGE: u16 = 2;
    pub const SURFACE_SET_INPUT_REGION: u16 = 5;
    pub const SURFACE_COMMIT: u16 = 6;
    pub const SHELL_GET_LAYER_SURFACE: u16 = 0;
    pub const LAYER_SET_SIZE: u16 = 0;
    pub const LAYER_SET_ANCHOR: u16 = 1;
    pub const LAYER_SET_EXCLUSIVE_ZONE: u16 = 2;
    pub const LAYER_SET_MARGIN: u16 = 3;
    pub const LAYER_ACK_CONFIGURE: u16 = 6;
    pub const LAYER_DESTROY: u16 = 7;
}

/// The same for the events that we look at.
mod event {
    pub const DISPLAY_ERROR: u16 = 0;
    pub const REGISTRY_GLOBAL: u16 = 0;
    pub const CALLBACK_DONE: u16 = 0;
    pub const LAYER_CONFIGURE: u16 = 0;
    pub const OUTPUT_NAME: u16 = 4;
}

/// Something that comes with a request.
enum Arg<'a> {
    Int(i32),
    Uint(u32),
    Text(&'a str),
}
use Arg::{Int, Text, Uint};

struct Event {
    object: u32,
    number: u16,
    body: Vec<u8>,
}

impl Event {
    /// The number at the start of the event, or `None` if it's too short.
    fn first(&self) -> Option<u32> {
        Some(u32::from_ne_bytes(*self.body.first_chunk()?))
    }

    /// The text that starts at `start`.
    fn text(&self, start: usize) -> Option<&str> {
        let (len, text) = self.body.get(start..)?.split_first_chunk()?;
        // It ends with a zero, which counts.
        let len = usize::try_from(u32::from_ne_bytes(*len)).ok()?;
        std::str::from_utf8(text.get(..len.checked_sub(1)?)?).ok()
    }
}

/// What is on the screen.
struct Shown {
    surface: u32,
    layer: u32,
    buffer: u32,
}

pub struct Overlay {
    socket: UnixStream,
    last_id: u32,
    compositor: u32,
    shm: u32,
    shell: u32,
    /// The screens, with their names.
    outputs: Vec<(String, u32)>,
    shown: Option<Shown>,
}

impl Overlay {
    pub fn connect() -> Result<Self> {
        let name = dirs::from_env(SOCKET).with_context(|| format!("{SOCKET} isn't set"))?;
        // A full path stays as it is.
        let path = dirs::from_env("XDG_RUNTIME_DIR")
            .unwrap_or_default()
            .join(name);
        let socket = UnixStream::connect(&path)
            .with_context(|| format!("can't connect to {}", path.display()))?;
        Self::on(socket)
    }

    fn on(socket: UnixStream) -> Result<Self> {
        socket.set_read_timeout(Some(LIMIT))?;
        socket.set_write_timeout(Some(LIMIT))?;
        let mut this = Self {
            socket,
            last_id: DISPLAY,
            compositor: 0,
            shm: 0,
            shell: 0,
            outputs: Vec::new(),
            shown: None,
        };

        let registry = this.new_id();
        this.send(DISPLAY, request::DISPLAY_GET_REGISTRY, &[Uint(registry)])?;
        let mut outputs = Vec::new();
        for global in this.events_so_far()? {
            if (global.object, global.number) != (registry, event::REGISTRY_GLOBAL) {
                continue;
            }
            // For all but the screens, the first version has what we need.
            let (id, version) = match global.text(4) {
                Some("wl_compositor") => (&mut this.compositor, 1),
                Some("wl_shm") => (&mut this.shm, 1),
                Some("zwlr_layer_shell_v1") => (&mut this.shell, 1),
                Some("wl_output") => {
                    outputs.push(0);
                    // The one that tells their names.
                    (outputs.last_mut().context("just added")?, 4)
                }
                _ => continue,
            };
            this.last_id += 1;
            *id = this.last_id;
            let id = *id;
            let (name, interface) = (global.first(), global.text(4));
            let (name, interface) = name.zip(interface).context(TOO_SHORT)?;
            let args = [Uint(name), Text(interface), Uint(version), Uint(id)];
            this.send(registry, request::REGISTRY_BIND, &args)?;
        }
        let found = [this.compositor, this.shm, this.shell];
        ensure!(!found.contains(&0), "the compositor can't show a layer");
        for event in this.events_so_far()? {
            if outputs.contains(&event.object) && event.number == event::OUTPUT_NAME {
                let name = event.text(0).context(TOO_SHORT)?.to_string();
                this.outputs.push((name, event.object));
            }
        }
        Ok(this)
    }

    /// Show a border here instead of where it was. The place is from the corner
    /// of the screen with this name.
    pub fn show(&mut self, screen: &str, place: Rect, flash: Flash) -> Result<()> {
        const OVERLAY: u32 = 3;
        const TOP_LEFT: u32 = 1 | 4;
        // Also over the space that a bar keeps for itself.
        const IGNORE_BARS: i32 = -1;
        const ARGB: u32 = 0;
        let (width, height) = (place.width, place.height);
        let output = self.outputs.iter().find(|(name, _)| name == screen);
        let (_, output) = *output.context("the screen is new")?;

        let surface = self.new_id();
        let args = [Uint(surface)];
        self.send(self.compositor, request::COMPOSITOR_CREATE_SURFACE, &args)?;
        let layer = self.new_id();
        let args = [
            Uint(layer),
            Uint(surface),
            Uint(output),
            Uint(OVERLAY),
            Text("claude-focus"),
        ];
        self.send(self.shell, request::SHELL_GET_LAYER_SURFACE, &args)?;
        let size = [Uint(width.try_into()?), Uint(height.try_into()?)];
        self.send(layer, request::LAYER_SET_SIZE, &size)?;
        self.send(layer, request::LAYER_SET_ANCHOR, &[Uint(TOP_LEFT)])?;
        let zone = [Int(IGNORE_BARS)];
        self.send(layer, request::LAYER_SET_EXCLUSIVE_ZONE, &zone)?;
        let margin = [Int(place.y), Int(0), Int(0), Int(place.x)];
        self.send(layer, request::LAYER_SET_MARGIN, &margin)?;
        // Clicks go through it: no part of it takes them.
        let nowhere = self.new_id();
        let args = [Uint(nowhere)];
        self.send(self.compositor, request::COMPOSITOR_CREATE_REGION, &args)?;
        self.send(surface, request::SURFACE_SET_INPUT_REGION, &[Uint(nowhere)])?;
        self.send(nowhere, request::REGION_DESTROY, &[])?;
        self.send(surface, request::SURFACE_COMMIT, &[])?;

        // It may only get its content after this.
        let serial = loop {
            let event = self.next_event()?;
            if (event.object, event.number) == (layer, event::LAYER_CONFIGURE) {
                break event.first().context(TOO_SHORT)?;
            }
        };
        self.send(layer, request::LAYER_ACK_CONFIGURE, &[Uint(serial)])?;

        let (file, len) = picture(width, height, flash)?;
        let pool = self.new_id();
        let args = [Uint(pool), Int(len)];
        self.send_with(
            self.shm,
            request::SHM_CREATE_POOL,
            &args,
            Some(file.as_fd()),
        )?;
        let buffer = self.new_id();
        let args = [
            Uint(buffer),
            Int(0),
            Int(width),
            Int(height),
            Int(width * 4),
            Uint(ARGB),
        ];
        self.send(pool, request::POOL_CREATE_BUFFER, &args)?;
        self.send(pool, request::POOL_DESTROY, &[])?;
        self.send(
            surface,
            request::SURFACE_ATTACH,
            &[Uint(buffer), Int(0), Int(0)],
        )?;
        let all = [Int(0), Int(0), Int(width), Int(height)];
        self.send(surface, request::SURFACE_DAMAGE, &all)?;
        self.send(surface, request::SURFACE_COMMIT, &[])?;
        // Only now, so that it's never gone in between.
        self.hide()?;
        self.shown = Some(Shown {
            surface,
            layer,
            buffer,
        });
        Ok(())
    }

    pub fn hide(&mut self) -> Result<()> {
        if let Some(shown) = self.shown.take() {
            self.send(shown.layer, request::LAYER_DESTROY, &[])?;
            self.send(shown.surface, request::SURFACE_DESTROY, &[])?;
            self.send(shown.buffer, request::BUFFER_DESTROY, &[])?;
        }
        Ok(())
    }

    /// The number for the object that the next request makes. None may be left out.
    fn new_id(&mut self) -> u32 {
        self.last_id += 1;
        self.last_id
    }

    fn send(&mut self, object: u32, number: u16, args: &[Arg]) -> Result<()> {
        self.send_with(object, number, args, None)
    }

    /// Send a request, with an open file for the compositor if there is one.
    fn send_with(
        &mut self,
        object: u32,
        number: u16,
        args: &[Arg],
        file: Option<BorrowedFd>,
    ) -> Result<()> {
        let mut body = Vec::new();
        put(&mut body, args);
        let len = u32::try_from(8 + body.len())?;
        let mut message = object.to_ne_bytes().to_vec();
        message.extend((len << 16 | u32::from(number)).to_ne_bytes());
        message.extend(body);
        let Some(file) = file else {
            return Ok(self.socket.write_all(&message)?);
        };
        let mut space = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut files = SendAncillaryBuffer::new(&mut space);
        let file = [file];
        ensure!(files.push(SendAncillaryMessage::ScmRights(&file)));
        let message = [IoSlice::new(&message)];
        let sent = sendmsg(&self.socket, &message, &mut files, SendFlags::NOSIGNAL)?;
        ensure!(sent == message[0].len(), "the message was cut off");
        Ok(())
    }

    /// The events up to now, among them what the requests up to now lead to.
    fn events_so_far(&mut self) -> Result<Vec<Event>> {
        let callback = self.new_id();
        self.send(DISPLAY, request::DISPLAY_SYNC, &[Uint(callback)])?;
        let mut events = Vec::new();
        loop {
            let event = self.next_event()?;
            if (event.object, event.number) == (callback, event::CALLBACK_DONE) {
                return Ok(events);
            }
            events.push(event);
        }
    }

    /// Wait for the next event, whatever it's about.
    fn next_event(&mut self) -> Result<Event> {
        let mut header = [[0; 4]; 2];
        self.socket.read_exact(header.as_flattened_mut())?;
        let [object, second] = header.map(u32::from_ne_bytes);
        let len = usize::try_from(second >> 16)?;
        let mut body = vec![0; len.checked_sub(8).context(TOO_SHORT)?];
        self.socket.read_exact(&mut body)?;
        let number = (second & 0xffff) as u16;
        if (object, number) == (DISPLAY, event::DISPLAY_ERROR) {
            // After the object and the kind of error comes what it is.
            bail!(
                "{}",
                String::from_utf8_lossy(body.get(12..).unwrap_or_default())
            );
        }
        Ok(Event {
            object,
            number,
            body,
        })
    }
}

/// Write `args` as they go in a message: in units of 4 bytes.
fn put(body: &mut Vec<u8>, args: &[Arg]) {
    for arg in args {
        match arg {
            Int(n) => body.extend(n.to_ne_bytes()),
            Uint(n) => body.extend(n.to_ne_bytes()),
            Text(text) => {
                // With the zero at its end.
                let len = text.len() + 1;
                body.extend((len as u32).to_ne_bytes());
                body.extend(text.as_bytes());
                body.resize(body.len() + 1 + len.next_multiple_of(4) - len, 0);
            }
        }
    }
}

/// A picture of a border, in a file that is only in memory, and its length.
fn picture(width: i32, height: i32, flash: Flash) -> Result<(File, i32)> {
    let row = usize::try_from(width)?;
    let mut pixels = vec![0; row * usize::try_from(height)?];
    for line in border::lines(width, height, flash.width) {
        let (left, right) = (usize::try_from(line.x)?, usize::try_from(line.right())?);
        let (top, bottom) = (usize::try_from(line.y)?, usize::try_from(line.bottom())?);
        for row in pixels.chunks_exact_mut(row).take(bottom).skip(top) {
            row[left..right].fill(0xff00_0000 | flash.color.0);
        }
    }
    let mut file = File::from(memfd_create("claude-focus", MemfdFlags::CLOEXEC)?);
    let bytes: Vec<u8> = pixels.into_iter().flat_map(u32::to_ne_bytes).collect();
    file.write_all(&bytes)?;
    Ok((file, bytes.len().try_into()?))
}

#[cfg(test)]
mod tests {
    use std::io::Seek;

    use super::*;
    use crate::border::Color;

    const FLASH: Flash = Flash {
        duration_ms: 3000,
        width: 2,
        color: Color(0xff_88_00),
    };

    /// A compositor with two screens, which gives the least answer that will do.
    /// Returns the requests once the client is gone: the kind of object, the
    /// number of the request, and the numbers in it.
    fn compositor(mut socket: UnixStream) -> Vec<(&'static str, u16, Vec<u32>)> {
        const GLOBALS: [&str; 6] = [
            "wl_compositor",
            "wl_seat", // which we don't need
            "wl_shm",
            "wl_output",
            "wl_output",
            "zwlr_layer_shell_v1",
        ];
        let mut kinds = vec!["none", "display"];
        let mut log = Vec::new();
        let mut header = [0; 8];
        while socket.read_exact(&mut header).is_ok() {
            let [object, second] =
                [0, 4].map(|i| u32::from_ne_bytes(*header[i..].first_chunk().unwrap()));
            let number = (second & 0xffff) as u16;
            let mut body = vec![0; (second >> 16) as usize - 8];
            socket.read_exact(&mut body).unwrap();
            let words: Vec<_> = body
                .as_chunks()
                .0
                .iter()
                .map(|w| u32::from_ne_bytes(*w))
                .collect();
            let kind = kinds[object as usize];

            let mut answer = |object: u32, number: u16, args: &[Arg]| {
                let mut body = Vec::new();
                put(&mut body, args);
                let second = (body.len() as u32 + 8) << 16 | u32::from(number);
                for part in [&object.to_ne_bytes()[..], &second.to_ne_bytes(), &body] {
                    socket.write_all(part).unwrap();
                }
            };
            // New objects have to get the next number.
            let (new, id) = match (kind, number) {
                ("display", 0) => ("callback", words[0]),
                ("display", 1) => ("registry", words[0]),
                ("registry", 0) => (GLOBALS[words[0] as usize], *words.last().unwrap()),
                ("wl_compositor", 0) => ("surface", words[0]),
                ("wl_compositor", 1) => ("region", words[0]),
                ("wl_shm", 0) => ("pool", words[0]),
                ("pool", 0) => ("buffer", words[0]),
                ("zwlr_layer_shell_v1", 0) => ("layer", words[0]),
                _ => ("", 0),
            };
            if id > 0 {
                assert_eq!(id as usize, kinds.len(), "{kind} {number}");
                kinds.push(new);
            }
            match new {
                "callback" => answer(id, 0, &[Uint(1)]),
                "registry" => {
                    for (name, interface) in (0..).zip(GLOBALS) {
                        answer(id, 0, &[Uint(name), Text(interface), Uint(4)]);
                    }
                }
                // Before its name comes its size, for one.
                "wl_output" => {
                    answer(id, 1, &[Uint(3), Int(1920), Int(1080), Int(60_000)]);
                    answer(id, 4, &[Text(["DP-1", "HDMI-A-1"][words[0] as usize - 3])]);
                }
                "layer" => answer(id, 0, &[Uint(77), Uint(0), Uint(0)]),
                _ => {}
            }
            log.push((kind, number, words));
        }
        log
    }

    #[test]
    fn a_border_is_shown_on_the_right_screen_and_moved() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let compositor = std::thread::spawn(|| compositor(theirs));
        let mut overlay = Overlay::on(ours).unwrap();
        let start = overlay.last_id;
        let output = overlay.outputs[1].1;
        let mut place = Rect {
            x: 97,
            y: 40,
            width: 20,
            height: 10,
        };
        assert!(overlay.show("DP-9", place, FLASH).is_err());
        overlay.show("HDMI-A-1", place, FLASH).unwrap();
        place.x = 200;
        overlay.show("DP-1", place, FLASH).unwrap();
        overlay.hide().unwrap();
        overlay.hide().unwrap();
        drop(overlay);

        let log = compositor.join().unwrap();
        let shown = log.iter().position(|l| l.0 == "wl_compositor").unwrap();
        let log = &log[shown..];
        let [surface, layer, region, pool, buffer] = [1, 2, 3, 4, 5].map(|n| start + n);
        let first = [
            ("wl_compositor", 0, vec![surface]),
            // On top of everything. The rest is the text.
            ("zwlr_layer_shell_v1", 0, vec![layer, surface, output, 3]),
            ("layer", 0, vec![20, 10]),
            ("layer", 1, vec![1 | 4]),
            ("layer", 2, vec![u32::MAX]),
            ("layer", 3, vec![40, 0, 0, 97]),
            // An empty region takes the clicks.
            ("wl_compositor", 1, vec![region]),
            ("surface", 5, vec![region]),
            ("region", 0, vec![]),
            ("surface", 6, vec![]),
            ("layer", 6, vec![77]),
            ("wl_shm", 0, vec![pool, 800]),
            ("pool", 0, vec![buffer, 0, 20, 10, 80, 0]),
            ("pool", 1, vec![]),
            ("surface", 1, vec![buffer, 0, 0]),
            ("surface", 2, vec![0, 0, 20, 10]),
            ("surface", 6, vec![]),
        ];
        for (got, expected) in log.iter().zip(&first) {
            assert_eq!((got.0, got.1), (expected.0, expected.1));
            assert_eq!(got.2[..expected.2.len()], expected.2);
        }
        // The first one goes when the second is there, which goes at the end.
        let gone =
            ["layer", "surface", "buffer"].map(|kind| (kind, if kind == "layer" { 7 } else { 0 }));
        let requests: Vec<_> = log.iter().map(|l| (l.0, l.1)).collect();
        assert_eq!(requests.len(), 2 * first.len() + 2 * gone.len());
        assert_eq!(requests[2 * first.len()..][..3], gone);
        assert_eq!(requests[2 * first.len()..][3..], gone);
    }

    #[test]
    fn an_error_from_the_compositor_is_told() {
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        let mut body = Vec::new();
        put(&mut body, &[Uint(5), Uint(1), Text("no such thing")]);
        let second = (body.len() as u32 + 8) << 16;
        for part in [&DISPLAY.to_ne_bytes()[..], &second.to_ne_bytes(), &body] {
            theirs.write_all(part).unwrap();
        }
        let error = Overlay::on(ours).err().unwrap().to_string();
        assert!(error.contains("no such thing"), "{error}");
    }

    #[test]
    fn the_picture_has_only_the_lines() {
        let (mut file, len) = picture(8, 9, FLASH).unwrap();
        file.rewind().unwrap();
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).unwrap();
        assert_eq!((bytes.len(), len), (8 * 9 * 4, 8 * 9 * 4));
        let pixels: Vec<_> = bytes
            .as_chunks()
            .0
            .iter()
            .map(|p| u32::from_ne_bytes(*p))
            .collect();
        let row = |y: usize| -> String {
            let pixel = |p: &u32| {
                if *p == 0xffff_8800 {
                    '#'
                } else if *p == 0 {
                    '.'
                } else {
                    '?'
                }
            };
            pixels[y * 8..][..8].iter().map(pixel).collect()
        };
        let rows: Vec<_> = (0..9).map(row).collect();
        let (full, sides) = ("########", "##....##");
        assert_eq!(
            rows,
            [full, full, sides, sides, sides, sides, sides, full, full]
        );
    }
}
