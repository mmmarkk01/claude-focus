//! Raising windows in Sway, through its IPC socket (`man 7 sway-ipc`), and the
//! border around them.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;

use anyhow::{ensure, Context, Result};
use serde::Deserialize;

use crate::border::{self, Border, Flash, Rect};
use crate::dirs;
use crate::wayland::Overlay;
use crate::windows::{Desktop, Window};

/// Where Sway says its socket is. It sets this for every program it starts.
pub const SOCKET: &str = "SWAYSOCK";

const MAGIC: &[u8] = b"i3-ipc";
const RUN_COMMAND: u32 = 0;
const GET_TREE: u32 = 4;

pub struct Sway(UnixStream);

impl Sway {
    /// Send a message and return the reply to it, which is JSON.
    fn ask(&mut self, kind: u32, payload: &str) -> Result<Vec<u8>> {
        let len = u32::try_from(payload.len())?;
        let mut message = MAGIC.to_vec();
        message.extend(len.to_ne_bytes());
        message.extend(kind.to_ne_bytes());
        message.extend(payload.as_bytes());
        self.0.write_all(&message)?;

        // The same header comes before the reply.
        let mut magic = [0; MAGIC.len()];
        let (mut len, mut kind) = ([0; 4], [0; 4]);
        for part in [&mut magic[..], &mut len, &mut kind] {
            self.0.read_exact(part)?;
        }
        ensure!(magic == MAGIC, "the reply isn't from Sway");
        let len = u32::from_ne_bytes(len);
        let mut reply = Vec::new();
        (&self.0).take(len.into()).read_to_end(&mut reply)?;
        Ok(reply)
    }
}

impl Desktop for Sway {
    const NAME: &'static str = "Sway";
    type Id = i64;

    fn connect() -> Result<Self> {
        let path = dirs::from_env(SOCKET).with_context(|| format!("{SOCKET} isn't set"))?;
        let socket = UnixStream::connect(&path)
            .with_context(|| format!("can't connect to {}", path.display()))?;
        Ok(Self(socket))
    }

    fn windows(&mut self) -> Result<Vec<Window<i64>>> {
        windows_in(&self.ask(GET_TREE, "")?)
    }

    fn raise(&mut self, id: &i64) -> Result<()> {
        #[derive(Deserialize)]
        struct Done {
            success: bool,
        }
        let reply = self.ask(RUN_COMMAND, &format!("[con_id={id}] focus"))?;
        let done: Vec<Done> = serde_json::from_slice(&reply)?;
        ensure!(
            done.iter().all(|d| d.success),
            "Sway can't focus the window: {}",
            String::from_utf8_lossy(&reply)
        );
        Ok(())
    }

    fn flash(&mut self, id: &i64, flash: Flash) -> Result<()> {
        border::start(id, flash)
    }
}

/// The border around the window with this id.
pub struct SwayBorder {
    sway: Sway,
    overlay: Overlay,
    window: i64,
    flash: Flash,
    /// Where it is now, if it's on the screen.
    shown: Option<Place>,
}

impl SwayBorder {
    pub fn new(window: i64, flash: Flash) -> Result<Self> {
        Ok(Self {
            sway: Sway::connect()?,
            overlay: Overlay::connect()?,
            window,
            flash,
            shown: None,
        })
    }
}

impl Border for SwayBorder {
    fn follow(&mut self) -> Result<()> {
        let tree = self.sway.ask(GET_TREE, "")?;
        let place = border_in(&tree, self.window, self.flash.width)?;
        if place != self.shown {
            match &place {
                Some(place) => self.overlay.show(&place.screen, place.rect, self.flash)?,
                None => self.overlay.hide()?,
            }
            self.shown = place;
        }
        Ok(())
    }
}

/// A part of the tree that Sway keeps: an output, a workspace, a group of
/// windows, or a window.
#[derive(Deserialize)]
struct Node {
    id: i64,
    #[serde(rename = "type", default)]
    kind: String,
    rect: Option<Rect>,
    /// Its title bar.
    deco_rect: Option<Rect>,
    /// What is around it: "normal" has a title bar.
    border: Option<String>,
    /// Only a window has this one: whether any of it is on a screen.
    #[serde(default)]
    visible: bool,
    name: Option<String>,
    /// Only a window has one.
    pid: Option<u32>,
    #[serde(default)]
    focused: bool,
    /// The ids of the nodes inside it, the most recently focused first.
    #[serde(default)]
    focus: Vec<i64>,
    #[serde(default)]
    nodes: Vec<Node>,
    #[serde(default)]
    floating_nodes: Vec<Node>,
}

fn windows_in(tree: &[u8]) -> Result<Vec<Window<i64>>> {
    let mut windows = Vec::new();
    collect(serde_json::from_slice(tree)?, &mut windows);
    Ok(windows)
}

fn collect(node: Node, windows: &mut Vec<Window<i64>>) {
    if node.pid.is_some() {
        windows.push(Window {
            id: node.id,
            title: node.name.unwrap_or_default(),
            pid: node.pid,
            focused: node.focused,
        });
    }
    let mut inside = node.nodes;
    inside.extend(node.floating_nodes);
    // Those it doesn't list go last.
    inside.sort_by_key(|n| {
        let place = node.focus.iter().position(|id| *id == n.id);
        place.unwrap_or(usize::MAX)
    });
    for node in inside {
        collect(node, windows);
    }
}

/// Where a border goes.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Place {
    screen: String,
    /// From the corner of the screen.
    rect: Rect,
}

/// The place of the border around the window `id`. `None` when that is out of
/// sight. Fails when it has closed.
fn border_in(tree: &[u8], id: i64, width: u8) -> Result<Option<Place>> {
    /// The nodes from the root down to the first one that `is_it`.
    fn path<'a>(node: &'a Node, is_it: &impl Fn(&Node) -> bool) -> Option<Vec<&'a Node>> {
        if is_it(node) {
            return Some(vec![node]);
        }
        let mut inside = node.nodes.iter().chain(&node.floating_nodes);
        let mut path = inside.find_map(|n| path(n, is_it))?;
        path.insert(0, node);
        Some(path)
    }
    fn window_in<'a>(path: &[&'a Node]) -> Option<(&'a Node, Rect)> {
        let window = *path.last()?;
        let mut frame = window.rect?;
        // Its title bar isn't in there.
        if window.border.as_deref() == Some("normal") {
            let bar = window.deco_rect?.height;
            frame.y -= bar;
            frame.height += bar;
        }
        Some((window, frame))
    }

    let root: Node = serde_json::from_slice(tree)?;
    let path_to_it = path(&root, &|n| n.id == id).context("the window has closed")?;
    let place = || {
        let above = |kind| path_to_it.iter().find(|n| n.kind == kind);
        let (screen, area) = (above("output")?, above("workspace")?.rect?);
        let (window, frame) = window_in(&path_to_it)?;
        // The border is on top of everything. So not when the user goes to a
        // window in front of this one.
        let focused = path(&root, &|n| n.focused && n.pid.is_some());
        let is_behind = focused
            .and_then(|path| window_in(&path))
            .is_some_and(|(other, place)| other.id != id && place.overlaps(&frame));
        let corner = screen.rect?;
        let rect = border::around(frame, area, width);
        (window.visible && !is_behind).then(|| Place {
            screen: screen.name.clone().unwrap_or_default(),
            rect: Rect {
                x: rect.x - corner.x,
                y: rect.y - corner.y,
                ..rect
            },
        })
    };
    Ok(place())
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::*;

    #[test]
    fn windows_come_in_the_order_they_were_focused() {
        // Two workspaces. The first has a floating window, the second is showing
        // and has two windows in a group.
        let tree = r#"{"id": 1, "name": "root", "type": "root", "focused": false, "focus": [2],
            "nodes": [{"id": 2, "name": "eDP-1", "type": "output", "focus": [4, 3], "nodes": [
                {"id": 3, "name": "1", "type": "workspace", "focus": [6, 5],
                    "nodes": [{"id": 5, "name": "a", "pid": 50, "focused": false}],
                    "floating_nodes": [{"id": 6, "name": null, "pid": 60, "focused": false}]},
                {"id": 4, "name": "2", "type": "workspace", "focus": [7], "nodes": [
                    {"id": 7, "name": null, "type": "con", "focus": [9, 8], "nodes": [
                        {"id": 8, "name": "c [cf:x]", "pid": 80, "focused": false},
                        {"id": 9, "name": "d", "pid": 80, "focused": true}]}]}]}]}"#;
        let windows: Vec<_> = windows_in(tree.as_bytes())
            .unwrap()
            .into_iter()
            .map(|w| (w.id, w.title, w.pid, w.focused))
            .collect();
        assert_eq!(
            windows,
            [
                (9, "d".to_string(), Some(80), true),
                (8, "c [cf:x]".to_string(), Some(80), false),
                (6, String::new(), Some(60), false),
                (5, "a".to_string(), Some(50), false),
            ]
        );
    }

    /// A tree with a floating terminal, 8, on the second of two screens. That
    /// has a bar of 20. A window on the first one, 5, has the focus.
    fn two_screens() -> Value {
        let rect = |x, y, width, height| json!({"x": x, "y": y, "width": width, "height": height});
        json!({"id": 1, "type": "root", "nodes": [
            {"id": 2, "name": "DP-1", "type": "output", "rect": rect(0, 0, 1000, 800), "nodes": [
                {"id": 3, "type": "workspace", "rect": rect(0, 0, 1000, 800), "nodes": [
                    {"id": 5, "type": "con", "pid": 50, "focused": true, "visible": true,
                        "border": "none", "rect": rect(0, 0, 1000, 800)}]}]},
            {"id": 6, "name": "DP-2", "type": "output", "rect": rect(1000, 0, 1000, 800), "nodes": [
                {"id": 7, "type": "workspace", "rect": rect(1000, 20, 1000, 780), "floating_nodes": [
                    {"id": 8, "type": "floating_con", "pid": 80, "visible": true,
                        "border": "pixel", "rect": rect(1100, 100, 300, 200),
                        "deco_rect": rect(0, 0, 0, 0)},
                    {"id": 9, "type": "floating_con", "pid": 90, "visible": true,
                        "border": "pixel", "rect": rect(1300, 200, 300, 200)}]}]}]})
    }

    fn place_in(tree: &Value, id: i64) -> Option<Place> {
        border_in(tree.to_string().as_bytes(), id, 3).unwrap()
    }

    fn place(screen: &str, x: i32, y: i32, width: i32, height: i32) -> Place {
        let rect = Rect {
            x,
            y,
            width,
            height,
        };
        let screen = screen.to_string();
        Place { screen, rect }
    }

    #[test]
    fn the_border_is_around_the_window_on_its_screen() {
        let mut tree = two_screens();
        assert_eq!(place_in(&tree, 8), Some(place("DP-2", 97, 97, 306, 206)));
        // There is no room around this one.
        assert_eq!(place_in(&tree, 5), Some(place("DP-1", 0, 0, 1000, 800)));

        let window = &mut tree["nodes"][1]["nodes"][0]["floating_nodes"][0];
        window["border"] = "normal".into();
        window["deco_rect"]["height"] = 25.into();
        assert_eq!(place_in(&tree, 8), Some(place("DP-2", 97, 72, 306, 231)));
    }

    #[test]
    fn the_border_hides_with_the_window() {
        let mut tree = two_screens();
        assert!(border_in(tree.to_string().as_bytes(), 42, 3).is_err());

        tree["nodes"][0]["nodes"][0]["nodes"][0]["focused"] = false.into();
        let windows = &mut tree["nodes"][1]["nodes"][0]["floating_nodes"];
        // The other one is partly in front of it.
        windows[1]["focused"] = true.into();
        assert_eq!(place_in(&tree, 8), None);
        let windows = &mut tree["nodes"][1]["nodes"][0]["floating_nodes"];
        windows[1]["rect"]["x"] = 1400.into();
        assert_eq!(place_in(&tree, 8), Some(place("DP-2", 97, 97, 306, 206)));

        tree["nodes"][1]["nodes"][0]["floating_nodes"][0]["visible"] = false.into();
        assert_eq!(place_in(&tree, 8), None);
    }
}
