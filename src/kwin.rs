//! Raising windows in KDE Plasma on Wayland. Only KWin itself can do that there,
//! so we have it run a small script, and another one that draws the border:
//! <https://develop.kde.org/docs/plasma/kwin/api/>.

use std::fs::{self, OpenOptions};
use std::future::poll_fn;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use zbus::export::futures_core::Stream;
use zbus::message::Type;
use zbus::{block_on, Connection, Message, MessageStream};

use crate::border::Flash;
use crate::dbus::{is_unknown_object, session_bus};
use crate::windows::{Desktop, Window};
use crate::{dirs, sessions};

const DEST: &str = "org.kde.KWin";
const SCRIPTING: &str = "org.kde.kwin.Scripting";

/// What the script calls to give its answer. It's ours: no such interface exists.
const ANSWER: (&str, &str) = ("local.ClaudeFocus", "Answer");

/// What has KWin load a script, and the end of the file's name.
type Kind = (&'static str, &'static str);
const JAVASCRIPT: Kind = ("loadScript", "js");
const QML: Kind = ("loadDeclarativeScript", "qml");

const SCRIPT: &str = include_str!("kwin.js");

#[derive(Deserialize)]
struct Listed {
    id: String,
    title: String,
    /// -1 for what KWin shows itself, such as our border.
    pid: i64,
    focused: bool,
}

/// Draws the border, and unloads itself when that's done.
const BORDER: &str = include_str!("kwin_border.qml");

pub struct KWin {
    bus: Connection,
    /// Known once it has run a script.
    is_plasma_5: bool,
}

/// A name for a script that no other one has.
fn new_name() -> String {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    format!("claude-focus-{}-{count}", std::process::id())
}

/// The script for a border around the window `id`.
fn border_script(name: &str, id: &str, flash: Flash, is_plasma_5: bool) -> Result<String> {
    let imports = if is_plasma_5 {
        "import QtQuick 2.15; import QtQuick.Window 2.15; import org.kde.kwin 2.0"
    } else {
        "import QtQuick; import org.kde.kwin"
    };
    // JSON is also how QML writes a text.
    let script = BORDER
        .replace("$IS_PLASMA_5", &is_plasma_5.to_string())
        .replace("$WIDTH", &flash.width.to_string())
        .replace("$COLOR", &format!("\"{}\"", flash.color))
        .replace("$DURATION", &flash.duration().as_millis().to_string())
        .replace("$SCRIPT", &serde_json::to_string(name)?)
        .replace("$WINDOW", &serde_json::to_string(id)?);
    Ok(format!("{imports}\n{script}"))
}

/// A script that is there for KWin to read, until this is dropped.
struct ScriptFile(PathBuf);

impl ScriptFile {
    fn new(file: &str, script: &str) -> Result<Self> {
        let dir = sessions::base_dir().context("there is no folder to put a script in")?;
        dirs::create_private(&dir)?;
        let path = dir.join(file);
        // A process with our number may have left one, if it was stopped.
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&path)
            .with_context(|| format!("can't write {}", path.display()))?;
        let this = Self(path);
        file.write_all(script.as_bytes())?;
        Ok(this)
    }
}

impl Drop for ScriptFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

impl KWin {
    /// Have KWin run `script`, which is of this kind. It stays there until `unload`.
    /// Returns KWin's reply, whose sender is KWin's name on the bus.
    async fn start(&mut self, (load, kind): Kind, name: &str, script: &str) -> Result<Message> {
        let file = ScriptFile::new(&format!("{name}.{kind}"), script)?;
        let path = file.0.to_str().context("the path isn't UTF-8")?;
        let bus = &self.bus;
        let loaded = bus
            .call_method(
                Some(DEST),
                "/Scripting",
                Some(SCRIPTING),
                load,
                &(path, name),
            )
            .await?;
        let number: i32 = loaded.body().deserialize()?;
        ensure!(number >= 0, "KWin didn't load the script");

        let run = |path| bus.call_method(Some(DEST), path, Some("org.kde.kwin.Script"), "run", &());
        let ran = match run(format!("/Scripting/Script{number}")).await {
            // Its place in Plasma 5.
            Err(e) if is_unknown_object(&e) => {
                self.is_plasma_5 = true;
                run(format!("/{number}")).await
            }
            ran => ran,
        };
        if let Err(e) = ran {
            self.unload(name).await;
            return Err(e.into());
        }
        Ok(loaded)
    }

    async fn unload(&self, name: &str) {
        let scripting = Some(SCRIPTING);
        let _ = self
            .bus
            .call_method(Some(DEST), "/Scripting", scripting, "unloadScript", &name)
            .await;
    }

    /// Have KWin raise the `wanted` window, if any, and list all windows.
    async fn run_script(&mut self, wanted: Option<&str>) -> Result<Vec<Listed>> {
        let name = new_name();
        let caller = self.bus.unique_name().context("the bus gave us no name")?;
        // JSON is also how JavaScript writes a text, and nothing.
        let script = format!(
            "const caller = {}; const wanted = {};\n{SCRIPT}",
            serde_json::to_string(caller.as_str())?,
            serde_json::to_string(&wanted)?
        );
        // Listen before it can answer.
        let mut messages = MessageStream::from(&self.bus);
        let loaded = self.start(JAVASCRIPT, &name, &script).await?;
        let result = async {
            loop {
                let next = poll_fn(|cx| Pin::new(&mut messages).poll_next(cx)).await;
                let message = next.context("the bus closed the connection")??;
                let header = message.header();
                let called = (
                    header.interface().map(zbus::names::InterfaceName::as_str),
                    header.member().map(zbus::names::MemberName::as_str),
                );
                if message.message_type() == Type::MethodCall
                    && called == (Some(ANSWER.0), Some(ANSWER.1))
                    // Any program may call us, but only KWin's answer counts.
                    && header.sender() == loaded.header().sender()
                {
                    let answer: String = message.body().deserialize()?;
                    return anyhow::Ok(serde_json::from_str(&answer)?);
                }
            }
        }
        .await;
        self.unload(&name).await;
        result
    }

    /// Whether the screen is locked. No if KWin can't tell.
    async fn is_locked(&self) -> bool {
        let interface = Some("org.freedesktop.ScreenSaver");
        let reply = self
            .bus
            .call_method(Some(DEST), "/ScreenSaver", interface, "GetActive", &())
            .await;
        reply.is_ok_and(|reply| reply.body().deserialize().unwrap_or(false))
    }
}

impl Desktop for KWin {
    const NAME: &'static str = "KWin";
    type Id = String;

    fn connect() -> Result<Self> {
        Ok(Self {
            bus: block_on(session_bus())?,
            is_plasma_5: false,
        })
    }

    fn windows(&mut self) -> Result<Vec<Window<String>>> {
        let windows = block_on(self.run_script(None))?;
        let is_locked = block_on(self.is_locked());
        let windows = windows.into_iter().map(|w| Window {
            id: w.id,
            title: w.title,
            pid: u32::try_from(w.pid).ok(),
            // KWin still calls it active behind the lock screen, where the user
            // doesn't see it.
            focused: w.focused && !is_locked,
        });
        Ok(windows.collect())
    }

    fn raise(&mut self, id: &String) -> Result<()> {
        let windows = block_on(self.run_script(Some(id)))?;
        let found = windows.iter().any(|w| w.id == *id);
        ensure!(found, "the window has just closed");
        Ok(())
    }

    fn flash(&mut self, id: &String, flash: Flash) -> Result<()> {
        let name = new_name();
        let script = border_script(&name, id, flash, self.is_plasma_5)?;
        block_on(self.start(QML, &name, &script))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::border::Color;

    #[test]
    fn the_border_script_is_filled_in() {
        let flash = Flash {
            duration_ms: 1500,
            width: 5,
            color: Color(0xff_88_00),
        };
        let script = |is_plasma_5| border_script("a-1", "{b-2}", flash, is_plasma_5).unwrap();
        for part in [
            "isPlasma5: false",
            "size: 5\n",
            "\"#ff8800\"",
            "interval: 1500\n",
            "[\"a-1\"]",
            "=== \"{b-2}\"",
        ] {
            assert!(script(false).contains(part), "{part}");
        }
        assert!(!script(false).contains('$'));
        assert!(script(false).starts_with("import QtQuick; "));
        // Qt 5 wants versions.
        assert!(script(true).starts_with("import QtQuick 2.15; "));
        assert!(script(true).contains("isPlasma5: true"));
    }
}
