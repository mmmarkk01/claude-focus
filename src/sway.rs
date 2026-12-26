//! Raising windows in Sway, through its IPC socket (`man 7 sway-ipc`).

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;

use anyhow::{ensure, Context, Result};
use serde::Deserialize;

use crate::dirs;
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
}

/// A part of the tree that Sway keeps: an output, a workspace, a group of
/// windows, or a window.
#[derive(Deserialize)]
struct Node {
    id: i64,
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

#[cfg(test)]
mod tests {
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
}
