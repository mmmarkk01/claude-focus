//! Stub programs, and a session bus with only GNOME Shell or KWin on it, for tests
//! that run the real binary.

#![allow(dead_code)] // no test file uses all of it

use std::os::linux::net::SocketAddrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

use zbus::{block_on, connection, interface, Connection, Guid, Message, ObjectServer};

/// Make the program `name` in `dir`, a shell script that runs `body`.
///
/// `sh` writes the file, so no other test's fork can hold it open for writing:
/// running it would then fail with "Text file busy".
pub fn stub(dir: &Path, name: &str, body: &str) {
    let path = dir.join(name);
    let written = Command::new("sh")
        .args(["-c", r#"printf '#!/bin/sh\n%s\n' "$1" > "$0""#])
        .arg(&path)
        .arg(body)
        .status()
        .unwrap();
    assert!(written.success());
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// What the extension answers when it's to raise a window; runs on every call, and
/// for `IsSessionFocused` too.
type Answer = Arc<dyn Fn() -> (bool, bool) + Send + Sync>;

/// The calls that came in, as `Method(arguments)`.
#[derive(Clone, Default)]
pub struct Calls(Arc<Mutex<Vec<String>>>);

impl Calls {
    fn add(&self, call: String) {
        self.0.lock().unwrap().push(call);
    }

    pub fn list(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

/// The bus itself: a client says hello before anything else.
struct Bus;

#[interface(name = "org.freedesktop.DBus")]
impl Bus {
    fn hello(&self) -> &str {
        ":1.1"
    }
}

/// GNOME Shell's own object.
struct Shell {
    calls: Calls,
    is_overview_open: bool,
}

#[interface(name = "org.gnome.Shell")]
impl Shell {
    #[zbus(property)]
    fn shell_version(&self) -> &str {
        "49.1"
    }

    #[zbus(property)]
    fn overview_active(&self) -> bool {
        self.is_overview_open
    }

    #[zbus(property)]
    fn set_overview_active(&self, is_open: bool) {
        self.calls.add(format!("OverviewActive = {is_open}"));
    }
}

struct Below;

#[interface(name = "test.Below")]
impl Below {}

/// The current extension.
struct Extension {
    calls: Calls,
    answer: Answer,
}

#[interface(name = "org.gnome.Shell.Extensions.FocusByPid")]
impl Extension {
    #[zbus(out_args("found", "already_focused"))]
    fn raise_session(
        &self,
        marker: &str,
        pid: u32,
        duration_ms: u32,
        border_width: u8,
        border_color: u32,
    ) -> (bool, bool) {
        self.calls.add(format!(
            "RaiseSession({marker}, {pid}, {duration_ms}, {border_width}, {border_color:06x})"
        ));
        (self.answer)()
    }

    #[zbus(out_args("found", "already_focused"))]
    fn highlight_by_session(&self, marker: &str, pid: u32, duration_ms: u32) -> (bool, bool) {
        self.calls.add(format!(
            "HighlightBySession({marker}, {pid}, {duration_ms})"
        ));
        (self.answer)()
    }

    fn highlight_by_pid(&self, pid: u32, duration_ms: u32) -> bool {
        self.calls
            .add(format!("HighlightByPid({pid}, {duration_ms})"));
        true
    }

    fn is_session_focused(&self, marker: &str) -> bool {
        self.calls.add(format!("IsSessionFocused({marker})"));
        (self.answer)() == (true, true)
    }

    fn extension_version(&self) -> u32 {
        7
    }
}

/// An extension from before `RaiseSession` and `IsSessionFocused`.
struct PreviousExtension {
    calls: Calls,
    answer: Answer,
}

#[interface(name = "org.gnome.Shell.Extensions.FocusByPid")]
impl PreviousExtension {
    #[zbus(out_args("found", "already_focused"))]
    fn highlight_by_session(&self, marker: &str, pid: u32, duration_ms: u32) -> (bool, bool) {
        self.calls.add(format!(
            "HighlightBySession({marker}, {pid}, {duration_ms})"
        ));
        (self.answer)()
    }
}

/// An extension from before `HighlightBySession`.
struct OldExtension(Calls);

#[interface(name = "org.gnome.Shell.Extensions.FocusByPid")]
impl OldExtension {
    fn highlight_by_pid(&self, pid: u32, duration_ms: u32) -> bool {
        self.0.add(format!("HighlightByPid({pid}, {duration_ms})"));
        true
    }
}

pub const EXTENSION_PATH: &str = "/org/gnome/Shell/Extensions/FocusByPid";

/// The socket of the bus for `dir`: an abstract one named after the folder, as
/// the path of a socket file can't be longer than 107 bytes.
fn socket_name(dir: &Path) -> &str {
    dir.file_name().and_then(|n| n.to_str()).expect("a name")
}

fn listen(dir: &Path) -> UnixListener {
    let address = SocketAddr::from_abstract_name(socket_name(dir)).expect("socket address");
    UnixListener::bind_addr(&address).expect("listen on the fake bus")
}

/// The `DBUS_SESSION_BUS_ADDRESS` of the bus for `dir`.
pub fn address(dir: &Path) -> String {
    format!("unix:abstract={}", socket_name(dir))
}

/// Serve every client of a new bus for `dir`, for as long as the test process runs.
fn serve(
    dir: &Path,
    add: impl Fn(connection::Builder<'static>) -> connection::Builder<'static> + Send + Sync + 'static,
) {
    let listener = listen(dir);
    let add = Arc::new(add);
    std::thread::spawn(move || {
        for client in listener.incoming() {
            let (client, add): (UnixStream, _) = (client.expect("accept a client"), add.clone());
            std::thread::spawn(move || {
                block_on(async {
                    let bus = connection::Builder::unix_stream(client)
                        .server(Guid::generate())
                        .p2p()
                        .serve_at("/org/freedesktop/DBus", Bus);
                    // A client may hang up at any point.
                    if let Ok(bus) = add(bus).build().await {
                        bus.closed().await;
                    }
                });
            });
        }
    });
}

/// A bus for `dir` whose Shell runs the current extension.
pub fn with_extension(
    dir: &Path,
    answer: impl Fn() -> (bool, bool) + Send + Sync + 'static,
) -> Calls {
    let calls = Calls::default();
    let (log, answer): (_, Answer) = (calls.clone(), Arc::new(answer));
    serve(dir, move |bus| {
        let (calls, answer) = (log.clone(), answer.clone());
        bus.serve_at(EXTENSION_PATH, Extension { calls, answer })
    });
    calls
}

/// The same, but the Shell still runs an extension without `RaiseSession` and
/// `IsSessionFocused`.
pub fn with_previous_extension(
    dir: &Path,
    answer: impl Fn() -> (bool, bool) + Send + Sync + 'static,
) -> Calls {
    let calls = Calls::default();
    let (log, answer): (_, Answer) = (calls.clone(), Arc::new(answer));
    serve(dir, move |bus| {
        let (calls, answer) = (log.clone(), answer.clone());
        bus.serve_at(EXTENSION_PATH, PreviousExtension { calls, answer })
    });
    calls
}

/// A bus for `dir` whose Shell still runs an extension without `HighlightBySession`.
pub fn with_old_extension(dir: &Path) -> Calls {
    let calls = Calls::default();
    let log = calls.clone();
    serve(dir, move |bus| {
        bus.serve_at(EXTENSION_PATH, OldExtension(log.clone()))
    });
    calls
}

/// A bus for `dir` whose Shell, version 49.1, doesn't run the extension.
pub fn without_extension(dir: &Path) {
    without_extension_but_overview(dir, false);
}

/// The same, with the Shell's overview open or not. It stays so.
pub fn without_extension_but_overview(dir: &Path, is_overview_open: bool) -> Calls {
    let calls = Calls::default();
    let log = calls.clone();
    serve(dir, move |bus| {
        let shell = Shell {
            calls: log.clone(),
            is_overview_open,
        };
        bus.serve_at("/org/gnome/Shell", shell)
            // The real Shell describes any path, also one without an object. Here
            // that takes an object below it.
            .serve_at(format!("{EXTENSION_PATH}/below"), Below)
    });
    calls
}

/// A window that the fake KWin has.
#[derive(Clone)]
pub struct KWinWindow {
    pub id: &'static str,
    pub title: &'static str,
    pub pid: i32,
    pub focused: bool,
}

/// KWin as far as we use it. It doesn't run the script it gets, but answers what
/// the script would (tests/extension/kwin.test.mjs runs it).
struct Scripting {
    calls: Calls,
    windows: Vec<KWinWindow>,
}

#[interface(name = "org.kde.kwin.Scripting")]
impl Scripting {
    #[zbus(name = "loadScript")]
    async fn load_script(
        &self,
        path: &str,
        name: &str,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> i32 {
        let script = read_script(path, name);
        let constants = script.lines().next().unwrap();
        let wanted = constants.strip_prefix("const caller = \":1.1\"; const wanted = ");
        let wanted = wanted.expect(constants).trim_end_matches(';').to_string();
        let (calls, windows) = (self.calls.clone(), self.windows.clone());
        let script = LoadedScript {
            calls,
            windows,
            wanted,
        };
        server.at("/Scripting/Script3", script).await.unwrap();
        3
    }

    /// Loads the border, which unloads itself.
    #[zbus(name = "loadDeclarativeScript")]
    async fn load_declarative_script(
        &self,
        path: &str,
        name: &str,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> i32 {
        let script = read_script(path, name);
        assert!(script.contains(&format!("arguments: [\"{name}\"]")));
        let (_, window) = script.split_once("w.internalId) === ").unwrap();
        let border = LoadedBorder {
            calls: self.calls.clone(),
            window: window.split(')').next().unwrap().to_string(),
        };
        server.at("/Scripting/Script4", border).await.unwrap();
        4
    }

    #[zbus(name = "unloadScript")]
    async fn unload_script(
        &self,
        _name: &str,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> bool {
        let path = "/Scripting/Script3";
        server.remove::<LoadedScript, _>(path).await.unwrap()
    }
}

/// The script that KWin is asked to load.
fn read_script(path: &str, name: &str) -> String {
    assert!(name.starts_with("claude-focus-"), "{name}");
    let mode = std::fs::metadata(path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    std::fs::read_to_string(path).unwrap()
}

struct LoadedBorder {
    calls: Calls,
    window: String,
}

#[interface(name = "org.kde.kwin.Script")]
impl LoadedBorder {
    #[zbus(name = "run")]
    fn run(&self) {
        self.calls.add(format!("border {}", self.window));
    }
}

struct LoadedScript {
    calls: Calls,
    windows: Vec<KWinWindow>,
    wanted: String,
}

#[interface(name = "org.kde.kwin.Script")]
impl LoadedScript {
    #[zbus(name = "run")]
    async fn run(&self, #[zbus(connection)] bus: &Connection) {
        if self.wanted != "null" {
            self.calls.add(format!("raise {}", self.wanted));
        }
        let windows: Vec<_> = self
            .windows
            .iter()
            .map(|w| {
                serde_json::json!({
                    "id": w.id, "title": w.title, "pid": w.pid, "focused": w.focused,
                })
            })
            .collect();
        let answer = serde_json::Value::from(windows).to_string();
        let answer = Message::method_call("/", "Answer")
            .interface("local.ClaudeFocus")
            .build(&answer)
            .unwrap();
        bus.send(&answer).await.unwrap();
    }
}

/// A bus for `dir` with a KWin that has these windows. Returns which it raised,
/// and where it showed a border.
pub fn with_kwin(dir: &Path, windows: &[KWinWindow]) -> Calls {
    let calls = Calls::default();
    let (log, windows) = (calls.clone(), windows.to_vec());
    serve(dir, move |bus| {
        let (calls, windows) = (log.clone(), windows.clone());
        bus.serve_at("/Scripting", Scripting { calls, windows })
    });
    calls
}

/// A bus for `dir` that takes connections and then says nothing. It lasts as long
/// as the returned listener.
pub fn hung(dir: &Path) -> UnixListener {
    listen(dir)
}
