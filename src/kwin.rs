//! Raising windows in KDE Plasma on Wayland. Only KWin itself can do that there,
//! so we have it run a small script: <https://develop.kde.org/docs/plasma/kwin/api/>.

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
use zbus::{block_on, Connection, MessageStream};

use crate::dbus::{is_unknown_object, session_bus};
use crate::windows::{Desktop, Window};
use crate::{dirs, sessions};

const DEST: &str = "org.kde.KWin";
const SCRIPTING: &str = "org.kde.kwin.Scripting";

/// What the script calls to give its answer. It's ours: no such interface exists.
const ANSWER: (&str, &str) = ("local.ClaudeFocus", "Answer");

const SCRIPT: &str = include_str!("kwin.js");

#[derive(Deserialize)]
struct Listed {
    id: String,
    title: String,
    pid: u32,
    focused: bool,
}

pub struct KWin(Connection);

/// A script that is there for KWin to read, until this is dropped.
struct ScriptFile(PathBuf);

impl ScriptFile {
    fn new(name: &str, script: &str) -> Result<Self> {
        let dir = sessions::base_dir().context("there is no folder to put a script in")?;
        dirs::create_private(&dir)?;
        let path = dir.join(format!("{name}.js"));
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
    /// Have KWin raise the `wanted` window, if any, and list all windows.
    async fn run_script(&self, wanted: Option<&str>) -> Result<Vec<Listed>> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("claude-focus-{}-{count}", std::process::id());
        let caller = self.0.unique_name().context("the bus gave us no name")?;
        // JSON is also how JavaScript writes a text, and nothing.
        let script = format!(
            "const caller = {}; const wanted = {};\n{SCRIPT}",
            serde_json::to_string(caller.as_str())?,
            serde_json::to_string(&wanted)?
        );
        let file = ScriptFile::new(&name, &script)?;
        let path = file.0.to_str().context("the path isn't UTF-8")?;

        // Listen before it can answer.
        let mut messages = MessageStream::from(&self.0);
        let bus = &self.0;
        let scripting = Some(SCRIPTING);
        let loaded = bus
            .call_method(
                Some(DEST),
                "/Scripting",
                scripting,
                "loadScript",
                &(path, &name),
            )
            .await?;
        let number: i32 = loaded.body().deserialize()?;
        ensure!(number >= 0, "KWin didn't load the script");

        let result = async {
            let run =
                |path| bus.call_method(Some(DEST), path, Some("org.kde.kwin.Script"), "run", &());
            match run(format!("/Scripting/Script{number}")).await {
                // Its place in Plasma 5.
                Err(e) if is_unknown_object(&e) => run(format!("/{number}")).await?,
                reply => reply?,
            };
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
        let _ = bus
            .call_method(Some(DEST), "/Scripting", scripting, "unloadScript", &name)
            .await;
        result
    }

    /// Whether the screen is locked. No if KWin can't tell.
    async fn is_locked(&self) -> bool {
        let interface = Some("org.freedesktop.ScreenSaver");
        let reply = self
            .0
            .call_method(Some(DEST), "/ScreenSaver", interface, "GetActive", &())
            .await;
        reply.is_ok_and(|reply| reply.body().deserialize().unwrap_or(false))
    }
}

impl Desktop for KWin {
    const NAME: &'static str = "KWin";
    type Id = String;

    fn connect() -> Result<Self> {
        Ok(Self(block_on(session_bus())?))
    }

    fn windows(&mut self) -> Result<Vec<Window<String>>> {
        let windows = block_on(self.run_script(None))?;
        let is_locked = block_on(self.is_locked());
        let windows = windows.into_iter().map(|w| Window {
            id: w.id,
            title: w.title,
            pid: Some(w.pid),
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
}
