//! Which window `claude-focus focus <session>` raises on each desktop, and what it
//! says when it can't. Runs the real binary with a session bus, Sway or X server of
//! its own, and only a stub `tmux`, or nothing, on its PATH.

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::KWinWindow;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ConfigureWindowAux, ConnectionExt as _, CreateWindowAux,
    EventMask, ImageFormat, MapState, PropMode, WindowClass,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

/// What the extension answers: `(found, already_focused)`.
const RAISED: fn() -> (bool, bool) = || (true, false);
const NOT_FOUND: fn() -> (bool, bool) = || (false, false);
const NO_ANSWER: &str =
    "claude-focus: the GNOME extension didn't answer (see `claude-focus doctor`)\n";

/// A folder inside target/ for one test in one run, removed afterwards. It
/// holds one tracked session, `abc`, and is the binary's HOME, runtime
/// directory and PATH.
struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("focus-{name}-{}", std::process::id()));
        let sessions = dir.join("claude-focus/sessions");
        std::fs::create_dir_all(&sessions).expect("create sessions dir");
        std::fs::write(
            sessions.join("abc.json"),
            r#"{"id":"abc","precise":true,"requests":[],"idle":true}"#,
        )
        .expect("write session");
        Self(dir)
    }

    /// Put the session in pane `%3` of a tmux that has one client, and note the
    /// pane that gets selected.
    fn in_tmux(self) -> Self {
        std::fs::write(
            self.0.join("claude-focus/sessions/abc.json"),
            r#"{"id":"abc","precise":true,"requests":[],"idle":true,"tmux":{"socket":"/s","pane":"%3"}}"#,
        )
        .expect("write session");
        let selected = self.0.join("selected");
        self.stub(
            "tmux",
            &format!(
                "case \"$3\" in\ndisplay-message) echo '$0' ;;\nlist-clients) echo '$0 1 999999999 /dev/pts/1' ;;\nselect-pane) echo \"$5\" > '{}' ;;\nesac",
                selected.display()
            ),
        );
        self
    }

    /// `sh` writes the file, so no other test's fork can hold it open for
    /// writing: running it would then fail with "Text file busy".
    fn stub(&self, name: &str, body: &str) {
        let file = self.0.join(name);
        let written = Command::new("sh")
            .args(["-c", r#"printf '#!/bin/sh\n%s\n' "$1" > "$0""#])
            .arg(&file)
            .arg(body)
            .status()
            .expect("run sh");
        assert!(written.success());
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755))
            .expect("chmod stub");
    }

    /// Run `focus abc` on Wayland with this `XDG_CURRENT_DESKTOP`; return whether
    /// it succeeded, and its stderr.
    fn focus(&self, desktop: Option<&str>) -> (bool, String) {
        // An older program's display is there too.
        let mut env = vec![("WAYLAND_DISPLAY", "wayland-0"), ("DISPLAY", ":0")];
        env.extend(desktop.map(|d| ("XDG_CURRENT_DESKTOP", d)));
        self.focus_with(&env)
    }

    /// The same with these variables for the desktop.
    fn focus_with(&self, env: &[(&str, &str)]) -> (bool, String) {
        let out = self.run(&["focus", "abc"], env);
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_claude-focus"))
            .args(args)
            .env_clear()
            .env("HOME", &self.0)
            .env("XDG_CONFIG_HOME", self.0.join(".config"))
            .env("XDG_RUNTIME_DIR", &self.0)
            .env("DBUS_SESSION_BUS_ADDRESS", common::address(&self.0))
            .env("PATH", &self.0)
            .envs(env.iter().copied())
            .output()
            .expect("run claude-focus")
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn another_desktop_is_named_and_the_extension_not_asked() {
    let home = Home::new("desktop");
    let calls = common::with_extension(&home.0, RAISED);
    for (desktop, found) in [
        (Some("Hyprland"), "is \"Hyprland\""),
        (Some("Budgie:GNOME"), "is \"Budgie:GNOME\""),
        (
            Some("GNOME-Flashback:GNOME"),
            "is \"GNOME-Flashback:GNOME\"",
        ),
        (Some(""), "isn't set"),
        (None, "isn't set"),
    ] {
        let message = format!(
            "claude-focus: can't raise the window: on Wayland it needs GNOME, KDE Plasma or Sway, and XDG_CURRENT_DESKTOP {found}\n"
        );
        assert_eq!(home.focus(desktop), (false, message));
    }
    assert_eq!(calls.list(), [""; 0]);
}

#[test]
fn an_extension_that_does_not_answer_is_still_blamed() {
    let no_bus = Home::new("no-bus");
    assert_eq!(no_bus.focus(Some("GNOME")), (false, NO_ANSWER.into()));

    let not_loaded = Home::new("not-loaded");
    common::without_extension(&not_loaded.0);
    assert_eq!(not_loaded.focus(Some("GNOME")), (false, NO_ANSWER.into()));
}

#[test]
fn an_answer_is_reported_as_before() {
    let raised = Home::new("raised");
    common::with_extension(&raised.0, RAISED);
    assert_eq!(raised.focus(Some("GNOME")), (true, String::new()));

    let not_found = Home::new("not-found");
    common::with_extension(&not_found.0, NOT_FOUND);
    let message = "claude-focus: couldn't find that session's terminal window\n";
    assert_eq!(not_found.focus(Some("GNOME")), (false, message.into()));
}

#[test]
fn in_tmux_it_says_that_the_pane_is_showing() {
    // Without an `answer` the extension isn't loaded.
    let run = |name, answer: Option<fn() -> (bool, bool)>, desktop| {
        let home = Home::new(name).in_tmux();
        match answer {
            Some(answer) => drop(common::with_extension(&home.0, answer)),
            None => common::without_extension(&home.0),
        }
        let result = home.focus(Some(desktop));
        let selected = std::fs::read_to_string(home.0.join("selected")).expect("pane selected");
        assert_eq!(selected, "%3\n");
        result
    };
    let but = |problem: &str| {
        let message = format!("claude-focus: switched to its tmux pane, but {problem}\n");
        (false, message)
    };
    assert_eq!(
        run("tmux-desktop", None, "Hyprland"),
        but("can't raise the window: on Wayland it needs GNOME, KDE Plasma or Sway, and XDG_CURRENT_DESKTOP is \"Hyprland\"")
    );
    assert_eq!(
        run("tmux-no-answer", None, "GNOME"),
        but("the GNOME extension didn't answer (see `claude-focus doctor`)")
    );
    assert_eq!(
        run("tmux-not-found", Some(NOT_FOUND), "GNOME"),
        but("couldn't find that session's terminal window")
    );
    assert_eq!(
        run("tmux-raised", Some(RAISED), "GNOME"),
        (true, String::new())
    );
}

/// The title of a window that isn't the session's.
const OTHER: &str = "claude · other [cf:zzz]";
const TITLE: &str = "claude · project [cf:abc]";
const NO_WINDOW: &str = "claude-focus: couldn't find that session's terminal window\n";

#[test]
fn kwin_raises_the_window_with_the_marker() {
    let window = |id, title, focused| KWinWindow {
        id,
        title,
        pid: 1,
        focused,
    };
    let other = window("{o}", OTHER, true);

    let home = Home::new("kwin");
    // KWin has no process for what it shows itself, such as an earlier border.
    let border = KWinWindow {
        pid: -1,
        ..window("{b}", "", false)
    };
    let windows = [border, other.clone(), window("{1}", TITLE, false)];
    let raised = common::with_kwin(&home.0, &windows);
    assert_eq!(home.focus(Some("KDE")), (true, String::new()));
    assert_eq!(raised.list(), ["raise \"{1}\"", "border \"{1}\""]);
    // Nothing of the scripts stays behind.
    let mut left: Vec<_> = std::fs::read_dir(home.0.join("claude-focus"))
        .unwrap()
        .map(|file| file.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.starts_with("claude-focus-"))
        .collect();
    left.sort();
    assert_eq!(left, [""; 0]);

    let focused = Home::new("kwin-focused");
    let raised = common::with_kwin(&focused.0, &[window("{1}", TITLE, true)]);
    assert_eq!(focused.focus(Some("KDE")), (true, String::new()));
    assert_eq!(raised.list(), [""; 0]);

    let gone = Home::new("kwin-gone");
    let raised = common::with_kwin(&gone.0, &[other]);
    assert_eq!(gone.focus(Some("KDE")), (false, NO_WINDOW.into()));
    assert_eq!(raised.list(), [""; 0]);
}

#[test]
fn a_kwin_that_does_not_answer_is_blamed() {
    let message = "claude-focus: KWin didn't answer (see `claude-focus doctor`)\n";
    let no_bus = Home::new("kwin-no-bus");
    assert_eq!(no_bus.focus(Some("KDE")), (false, message.into()));
    let hung = Home::new("kwin-hung");
    let _bus = common::hung(&hung.0);
    assert_eq!(hung.focus(Some("KDE")), (false, message.into()));
}

/// A Sway at `socket` that has this tree and answers every command with `result`.
/// Returns the commands.
fn sway(socket: &Path, tree: String, result: &'static str) -> Arc<Mutex<Vec<String>>> {
    let listener = UnixListener::bind(socket).expect("listen as Sway");
    let commands = Arc::new(Mutex::new(Vec::new()));
    let log = commands.clone();
    std::thread::spawn(move || {
        for client in listener.incoming() {
            let mut client = client.expect("accept a client");
            let mut header = [0; 14];
            while client.read_exact(&mut header).is_ok() {
                assert_eq!(&header[..6], b"i3-ipc");
                let len = u32::from_ne_bytes(header[6..10].try_into().unwrap());
                let mut payload = vec![0; len as usize];
                client.read_exact(&mut payload).unwrap();
                let reply = match u32::from_ne_bytes(header[10..].try_into().unwrap()) {
                    0 => {
                        let command = String::from_utf8(payload).unwrap();
                        log.lock().unwrap().push(command);
                        result
                    }
                    4 => &tree,
                    other => panic!("message type {other}"),
                };
                header[6..10].copy_from_slice(&u32::try_from(reply.len()).unwrap().to_ne_bytes());
                client.write_all(&header).unwrap();
                client.write_all(reply.as_bytes()).unwrap();
            }
        }
    });
    commands
}

#[test]
fn sway_focuses_the_window_with_the_marker() {
    let tree = |title: &str, focused: bool| {
        format!(
            r#"{{"id": 1, "name": "root", "nodes": [
                {{"id": 7, "name": "{OTHER}", "pid": 1, "focused": {}}},
                {{"id": 8, "name": "{title}", "pid": 1, "focused": {focused}}}]}}"#,
            !focused
        )
    };
    // Whether it says that it worked, its message, and the commands to Sway.
    let run = |name, tree, result| {
        let home = Home::new(name);
        // A path in there is too long for a socket.
        let folder = std::fs::File::open(&home.0).unwrap();
        let socket = format!("/proc/{}/fd/{}/s", std::process::id(), folder.as_raw_fd());
        let commands = sway(Path::new(&socket), tree, result);
        let env = [("SWAYSOCK", &*socket), ("WAYLAND_DISPLAY", "wayland-1")];
        let (ok, message) = home.focus_with(&env);
        let commands = commands.lock().unwrap().clone();
        (ok, message, commands)
    };
    const DONE: &str = r#"[{"success": true}]"#;
    const FOCUS: &str = "[con_id=8] focus";
    assert_eq!(
        run("sway", tree(TITLE, false), DONE),
        (true, String::new(), vec![FOCUS.into()])
    );
    assert_eq!(
        run("sway-focused", tree(TITLE, true), DONE),
        (true, String::new(), vec![])
    );
    assert_eq!(
        run("sway-gone", tree("vim", false), DONE),
        (false, NO_WINDOW.into(), vec![])
    );
    let message = "claude-focus: Sway didn't answer (see `claude-focus doctor`)\n";
    let refused = r#"[{"success": false, "error": "No matching node."}]"#;
    assert_eq!(
        run("sway-refused", tree(TITLE, false), refused),
        (false, message.into(), vec![FOCUS.into()])
    );
}

/// An X server without a screen to show, and the connection of the test's own
/// window manager to it.
struct XServer {
    process: Child,
    display: String,
    x: RustConnection,
    root: u32,
}

impl XServer {
    /// `None` without Xvfb, except in CI, where that is a mistake.
    #[allow(clippy::print_stderr)] // the only way to tell about a skipped test
    fn start() -> Option<Self> {
        let started = Command::new("Xvfb")
            // Take a free display, and write its number to stdout.
            .args(["-displayfd", "1", "-screen", "0", "800x600x24"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let mut process = match started {
            Ok(process) => process,
            Err(e) if std::env::var_os("CI").is_none() => {
                eprintln!("X11 is not tested: can't start Xvfb: {e}");
                return None;
            }
            Err(e) => panic!("can't start Xvfb: {e}"),
        };
        let mut number = String::new();
        let stdout = process.stdout.take().unwrap();
        BufReader::new(stdout).read_line(&mut number).unwrap();
        let display = format!(":{}", number.trim());
        let (x, screen) = x11rb::connect(Some(&display)).expect("connect to Xvfb");
        let root = x.setup().roots[screen].root;
        // Only a window manager may ask for these, and it gets the requests.
        let events = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        let events = ChangeWindowAttributesAux::new().event_mask(events);
        let set = x.change_window_attributes(root, &events).unwrap();
        set.check().unwrap();
        Some(Self {
            process,
            display,
            x,
            root,
        })
    }

    fn atom(&self, name: &str) -> u32 {
        let atom = self.x.intern_atom(false, name.as_bytes()).unwrap();
        atom.reply().unwrap().atom
    }

    fn set(&self, window: u32, property: &str, kind: AtomEnum, value: &[u32]) {
        let property = self.atom(property);
        let set = self
            .x
            .change_property32(PropMode::REPLACE, window, property, kind, value);
        set.unwrap().check().unwrap();
    }

    /// Show a window in `parent`, on top of the ones before it.
    fn window(&self, parent: u32, (x, y): (i16, i16), (width, height): (u16, u16)) -> u32 {
        let id = self.x.generate_id().unwrap();
        self.x
            .create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                id,
                parent,
                x,
                y,
                width,
                height,
                0,
                WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new(),
            )
            .unwrap();
        self.x.map_window(id).unwrap().check().unwrap();
        id
    }

    fn title(&self, window: u32, title: &str) {
        let (name, utf8) = (self.atom("_NET_WM_NAME"), self.atom("UTF8_STRING"));
        let set = self
            .x
            .change_property8(PropMode::REPLACE, window, name, utf8, title.as_bytes());
        set.unwrap().check().unwrap();
    }

    /// The windows on the screen that the window manager has to leave alone.
    fn unmanaged(&self) -> Vec<u32> {
        let mut all = self
            .x
            .query_tree(self.root)
            .unwrap()
            .reply()
            .unwrap()
            .children;
        all.retain(|id| {
            // One can be gone by now.
            let reply = self.x.get_window_attributes(*id).unwrap().reply();
            reply.is_ok_and(|a| a.override_redirect && a.map_state == MapState::VIEWABLE)
        });
        all
    }

    /// The lines of the border: x, y, width and height, in that order.
    fn border(&self) -> Vec<[i32; 4]> {
        let place = |id| {
            let g = self.x.get_geometry(id).unwrap().reply().ok()?;
            Some([g.x.into(), g.y.into(), g.width.into(), g.height.into()])
        };
        let mut lines: Vec<_> = self.unmanaged().into_iter().filter_map(place).collect();
        lines.sort_unstable();
        lines
    }

    /// Wait until the border has these lines.
    fn wait_for_border(&self, lines: &[[i32; 4]]) {
        let start = Instant::now();
        while self.border() != lines {
            let waited = start.elapsed() < Duration::from_secs(10);
            assert!(waited, "{:?} instead of {lines:?}", self.border());
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// What the window manager was asked: the request, the window and the first
    /// number with it.
    fn requests(&self) -> Vec<(String, u32, u32)> {
        // Everything that others sent before this is there once it's answered.
        self.atom("sync");
        let mut requests = Vec::new();
        while let Some(event) = self.x.poll_for_event().unwrap() {
            if let Event::ClientMessage(m) = event {
                let name = self.x.get_atom_name(m.type_).unwrap().reply().unwrap().name;
                let name = String::from_utf8(name).unwrap();
                requests.push((name, m.window, m.data.as_data32()[0]));
            }
        }
        requests
    }
}

impl Drop for XServer {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

#[test]
fn x11_asks_the_window_manager_for_the_window_with_the_marker() {
    let Some(server) = XServer::start() else {
        return;
    };
    let home = Home::new("x11");
    let focus = || home.focus_with(&[("DISPLAY", &server.display), ("XDG_CURRENT_DESKTOP", "KDE")]);
    let root = server.root;

    // Nothing has said yet that it manages the windows.
    let message = "claude-focus: X11 didn't answer (see `claude-focus doctor`)\n";
    assert_eq!(focus(), (false, message.into()));

    let active = server.atom("_NET_ACTIVE_WINDOW");
    server.set(root, "_NET_SUPPORTED", AtomEnum::ATOM, &[active]);
    server.set(root, "_NET_CURRENT_DESKTOP", AtomEnum::CARDINAL, &[0]);
    let other = server.window(root, (0, 0), (300, 200));
    server.title(other, OTHER);
    // The session's is in a frame, and partly off the screen.
    let frame = server.window(root, (600, 100), (300, 200));
    let session = server.window(frame, (2, 20), (296, 178));
    server.title(session, TITLE);
    let windows = [session, other];
    server.set(
        root,
        "_NET_CLIENT_LIST_STACKING",
        AtomEnum::WINDOW,
        &windows,
    );
    let set_active = |id| server.set(root, "_NET_ACTIVE_WINDOW", AtomEnum::WINDOW, &[id]);

    // 2: the request comes from a tool of the user.
    let raise = ("_NET_ACTIVE_WINDOW".to_string(), session, 2);
    set_active(other);
    assert_eq!(focus(), (true, String::new()));
    assert_eq!(server.requests(), std::slice::from_ref(&raise));

    // From another desktop, that one has to be shown too.
    server.set(session, "_NET_WM_DESKTOP", AtomEnum::CARDINAL, &[3]);
    assert_eq!(focus(), (true, String::new()));
    let desktop = ("_NET_CURRENT_DESKTOP".to_string(), root, 3);
    assert_eq!(server.requests(), [desktop, raise.clone()]);

    // It has the focus already, and a window on top hides only a part of it.
    server.set(session, "_NET_WM_DESKTOP", AtomEnum::CARDINAL, &[0]);
    set_active(session);
    server.window(root, (0, 0), (700, 600));
    assert_eq!(focus(), (true, String::new()));
    assert_eq!(server.requests(), []);

    // A lock screen hides all of it that is on the screen.
    server.window(root, (0, 0), (800, 600));
    assert_eq!(focus(), (true, String::new()));
    assert_eq!(server.requests(), [raise]);

    // Its window has closed.
    server.x.destroy_window(session).unwrap().check().unwrap();
    assert_eq!(focus(), (false, NO_WINDOW.into()));
}

/// GNOME on X11, where the extension isn't always there.
#[test]
fn gnome_on_x11_does_without_the_extension() {
    let Some(server) = XServer::start() else {
        return;
    };
    let root = server.root;
    let active = server.atom("_NET_ACTIVE_WINDOW");
    server.set(root, "_NET_SUPPORTED", AtomEnum::ATOM, &[active]);
    let other = server.window(root, (400, 300), (100, 100));
    server.title(other, OTHER);
    let session = server.window(root, (100, 100), (200, 200));
    server.title(session, TITLE);
    let windows = [session, other];
    let list = "_NET_CLIENT_LIST_STACKING";
    server.set(root, list, AtomEnum::WINDOW, &windows);
    let set_active = |id| server.set(root, "_NET_ACTIVE_WINDOW", AtomEnum::WINDOW, &[id]);
    let env = [
        ("DISPLAY", &*server.display),
        ("XDG_CURRENT_DESKTOP", "GNOME"),
    ];
    let ok = (true, String::new());
    let raise = [("_NET_ACTIVE_WINDOW".to_string(), session, 2)];

    // Nobody but the extension is asked while that answers, whatever it says.
    let home = Home::new("gnome-x11-extension");
    common::with_extension(&home.0, NOT_FOUND);
    set_active(other);
    assert_eq!(home.focus_with(&env), (false, NO_WINDOW.into()));
    assert_eq!(server.requests(), []);

    let home = Home::new("gnome-x11");
    let calls = common::without_extension_but_overview(&home.0, false);
    assert_eq!(home.focus_with(&env), ok);
    assert_eq!(server.requests(), raise);
    server.wait_for_border(&[
        [100, 100, 3, 200],
        [100, 100, 200, 3],
        [100, 297, 200, 3],
        [297, 100, 3, 200],
    ]);
    set_active(session);
    assert_eq!(home.focus_with(&env), ok);
    assert_eq!(server.requests(), []);
    assert_eq!(calls.list(), [""; 0]);

    // On Wayland, X11 only has the windows of older programs.
    let on_wayland = [&env[..], &[("WAYLAND_DISPLAY", "wayland-0")]].concat();
    assert_eq!(home.focus_with(&on_wayland), (false, NO_ANSWER.into()));

    // The overview covers the window, and has to go first.
    let home = Home::new("gnome-x11-overview");
    let calls = common::without_extension_but_overview(&home.0, true);
    assert_eq!(home.focus_with(&env), ok);
    assert_eq!(server.requests(), raise);
    assert_eq!(calls.list(), ["OverviewActive = false"]);

    // `doctor` says what does and doesn't work, on Wayland too.
    let rows = |env| {
        let out = home.run(&["doctor"], env).stdout;
        let out = String::from_utf8(out).unwrap();
        let (_, rows) = out.split_once("  [PASS] desktop is GNOME\n").unwrap();
        rows.split_once("  [FAIL] Notification hook")
            .unwrap()
            .0
            .to_string()
    };
    const RELOGIN: &str =
        "log out/in or restart GNOME Shell to load the extension (GNOME Shell 49.1 is running)";
    const ENABLE: &str = "gnome-extensions enable focus-by-pid@claude.local";
    assert_eq!(
        rows(&env),
        format!(
            "  [WARN] extension answering on D-Bus
         {RELOGIN}. Without it auto-focus still works, but the tile, the settings window and the list of waiting sessions aren't there
  [WARN] extension enabled
         {ENABLE}
  [PASS] auto-focus works on this desktop (X11)
"
        )
    );
    assert_eq!(
        rows(&on_wayland),
        format!(
            "  [FAIL] extension answering on D-Bus
         fix: {RELOGIN}
  [FAIL] extension enabled
         fix: {ENABLE}
"
        )
    );
}

/// A Shell that only takes long may still raise the window itself.
#[test]
fn gnome_on_x11_leaves_a_slow_extension_to_it() {
    let Some(server) = XServer::start() else {
        return;
    };
    let home = Home::new("gnome-x11-slow");
    let _bus = common::hung(&home.0);
    let env = [
        ("DISPLAY", &*server.display),
        ("XDG_CURRENT_DESKTOP", "GNOME"),
    ];
    assert_eq!(home.focus_with(&env), (false, NO_ANSWER.into()));
    assert_eq!(server.requests(), []);
}

#[test]
fn x11_shows_a_border_that_goes_along_with_the_window() {
    const NO_BORDER: &[[i32; 4]] = &[];
    let Some(server) = XServer::start() else {
        return;
    };
    let (x, root) = (&server.x, server.root);
    let home = Home::new("x11-border");
    let config = home.0.join(".config/claude-focus");
    std::fs::create_dir_all(&config).unwrap();
    let set = |text| std::fs::write(config.join("config.toml"), text).unwrap();
    let focus = || {
        let result = home.focus_with(&[("DISPLAY", &server.display)]);
        assert_eq!(result, (true, String::new()));
    };
    let set_active = |id| server.set(root, "_NET_ACTIVE_WINDOW", AtomEnum::WINDOW, &[id]);
    // Blue, green and red.
    let color_at_98 = || {
        let image = x.get_image(ImageFormat::Z_PIXMAP, root, 98, 98, 1, 1, u32::MAX);
        image.unwrap().reply().unwrap().data[..3].to_vec()
    };

    let active = server.atom("_NET_ACTIVE_WINDOW");
    server.set(root, "_NET_SUPPORTED", AtomEnum::ATOM, &[active]);
    server.set(root, "_NET_CURRENT_DESKTOP", AtomEnum::CARDINAL, &[0]);
    // Below a panel.
    let area = [0, 30, 800, 570];
    server.set(root, "_NET_WORKAREA", AtomEnum::CARDINAL, &area);
    // The frame has an edge of 10 around it that can't be seen.
    let frame = server.window(root, (90, 90), (220, 240));
    let session = server.window(frame, (10, 30), (200, 200));
    let extents = [0, 0, 20, 0];
    server.set(session, "_NET_FRAME_EXTENTS", AtomEnum::CARDINAL, &extents);
    server.title(session, TITLE);
    let other = server.window(root, (500, 300), (200, 200));
    server.title(other, OTHER);
    let stack = |windows: &[u32]| {
        let list = "_NET_CLIENT_LIST_STACKING";
        server.set(root, list, AtomEnum::WINDOW, windows);
    };
    stack(&[session, other]);

    // The border is as set, and the command doesn't wait until it's gone. The
    // window with its title bar is at (100, 100), and 200 by 220.
    set_active(other);
    set("notification_timeout_ms = 1500\nborder_width = 5\nborder_color = \"#ff8800\"\n");
    focus();
    server.wait_for_border(&[
        [95, 95, 5, 230],
        [95, 95, 210, 5],
        [95, 320, 210, 5],
        [300, 95, 5, 230],
    ]);
    assert_eq!(color_at_98(), [0x00, 0x88, 0xff]);
    server.wait_for_border(NO_BORDER);

    set("notification_timeout_ms = 60000\n");
    focus();
    let around = [
        [97, 97, 3, 226],
        [97, 97, 206, 3],
        [97, 320, 206, 3],
        [300, 97, 3, 226],
    ];
    server.wait_for_border(&around);
    // It's green, and clicks go through it.
    assert_eq!(color_at_98(), [0x41, 0xff, 0x00]);
    x.warp_pointer(x11rb::NONE, root, 0, 0, 0, 0, 98, 98)
        .unwrap();
    let pointer = x.query_pointer(root).unwrap().reply().unwrap();
    assert_eq!((pointer.root_x, pointer.child), (98, frame));

    // In the corner below the panel there is no room for it around the window.
    let to_corner = ConfigureWindowAux::new().x(-10).y(20);
    x.configure_window(frame, &to_corner).unwrap();
    server.wait_for_border(&[
        [0, 30, 3, 223],
        [0, 30, 203, 3],
        [0, 250, 203, 3],
        [200, 30, 3, 223],
    ]);
    let back = ConfigureWindowAux::new().x(90).y(90);
    x.configure_window(frame, &back).unwrap();
    server.wait_for_border(&around);

    // Without knowing what a panel covers, it stays inside the window.
    let work_area = server.atom("_NET_WORKAREA");
    x.delete_property(root, work_area).unwrap();
    server.wait_for_border(&[
        [100, 100, 3, 220],
        [100, 100, 200, 3],
        [100, 317, 200, 3],
        [297, 100, 3, 220],
    ]);
    server.set(root, "_NET_WORKAREA", AtomEnum::CARDINAL, &area);
    server.wait_for_border(&around);

    // It hides with the window: on another desktop, minimized, or behind
    // another one or a lock screen.
    server.set(root, "_NET_CURRENT_DESKTOP", AtomEnum::CARDINAL, &[1]);
    server.set(session, "_NET_WM_DESKTOP", AtomEnum::CARDINAL, &[0]);
    server.wait_for_border(NO_BORDER);
    server.set(root, "_NET_CURRENT_DESKTOP", AtomEnum::CARDINAL, &[0]);
    server.wait_for_border(&around);
    x.unmap_window(frame).unwrap();
    server.wait_for_border(NO_BORDER);
    x.map_window(frame).unwrap();
    server.wait_for_border(&around);
    let over_it = ConfigureWindowAux::new().x(200).y(200);
    x.configure_window(other, &over_it).unwrap();
    server.wait_for_border(NO_BORDER);
    set_active(session);
    server.wait_for_border(&around);
    let lock_screen = server.window(root, (0, 0), (800, 600));
    server.wait_for_border(NO_BORDER);
    x.destroy_window(lock_screen).unwrap();
    server.wait_for_border(&around);

    // And it goes when the window does, long before its time is over.
    x.destroy_window(frame).unwrap();
    server.wait_for_border(NO_BORDER);
}
