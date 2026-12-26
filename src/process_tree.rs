use crate::debug_log::debug;
use crate::subprocess::output_within;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::HashSet;
use std::fs;
use std::process::Command;
use std::str::FromStr;
use std::time::Duration;

/// The GNOME extension refuses PIDs of anything else, so it carries the same
/// list (`extension/windowMatch.js`); a test below keeps the two in step.
const KNOWN_TERMINALS: &[&str] = &[
    "gnome-terminal-server",
    "gnome-terminal",
    "kitty",
    "alacritty",
    "wezterm-gui",
    "wezterm",
    "foot",
    "konsole",
    "xterm",
    "tilix",
    "terminator",
    "xfce4-terminal",
    "mate-terminal",
    "lxterminal",
    "sakura",
    "st",
    "urxvt",
    "rxvt",
    "kgx",
    "ptyxis",
    "ghostty",
];

/// Whether a process that runs `program` has this `/proc` comm name.
///
/// The kernel truncates the name to 15 chars (`TASK_COMM_LEN`), so
/// `gnome-terminal-server` (21 chars) arrives as `gnome-terminal-` (15). Match
/// on exact equality, OR — when the name is exactly 15 chars (i.e. possibly
/// truncated) — when the program's name starts with it.
fn is_name_of(program: &str, name: &str) -> bool {
    name == program || (name.len() == 15 && program.starts_with(name))
}

/// Whether a `/proc` comm name identifies a known terminal emulator.
fn is_known_terminal(name: &str) -> bool {
    KNOWN_TERMINALS.iter().any(|t| is_name_of(t, name))
}

/// Whether a `/proc` comm name is the tmux server's. No terminal is above that
/// one, so tmux must say where its sessions show. Above a `tmux: client` is the
/// terminal it runs in.
fn is_tmux_server(name: &str) -> bool {
    name == "tmux: server"
}

/// The terminal that `pid` runs in: its nearest ancestor that is one. Inside
/// tmux, that of a client which shows the session. `extra` are the names of
/// terminals that we don't know (`extra_terminals` in the config).
pub fn terminal_pid_from(pid: u32, extra: &[String]) -> Option<u32> {
    let terminal = Search::new(&Running, extra).above(pid);
    if terminal.is_none() {
        debug!("no known terminal above process {pid}");
    }
    terminal
}

/// What `doctor` tells about the terminal that we run in.
pub enum OurTerminal {
    Found {
        pid: u32,
        name: String,
    },
    /// The names of the processes above us. One may be a terminal.
    Unknown(Vec<String>),
    /// We don't run in one, like when the settings window starts us.
    None,
}

pub fn our_terminal(extra: &[String]) -> OurTerminal {
    let mut search = Search::new(&Running, extra);
    let found = search.above(std::os::unix::process::parent_id());
    if let Some(pid) = found {
        let name = Stat::read(pid).and_then(|stat| Some(full_name(stat.name()?, extra)));
        return OurTerminal::Found {
            pid,
            name: name.unwrap_or_default(),
        };
    }
    if !search.visited.iter().any(|v| v.in_terminal) {
        return OurTerminal::None;
    }
    let mut names: Vec<String> = search.visited.into_iter().map(|v| v.name).collect();
    names.dedup();
    OurTerminal::Unknown(names)
}

/// The name of a terminal, with what the kernel cut off.
fn full_name(name: &str, extra: &[String]) -> String {
    let known = KNOWN_TERMINALS.iter().copied();
    let mut terminals = known.chain(extra.iter().map(String::as_str));
    let full = terminals.find(|t| is_name_of(t, name));
    full.unwrap_or(name).to_string()
}

/// What a `Search` asks about processes. Its tests make them up.
trait Processes {
    fn stat(&self, pid: u32) -> Option<Stat>;
    /// See `tmux_client_pids`.
    fn tmux_clients(&self, server: u32, child: u32) -> Option<Vec<u32>>;
}

/// The processes that run on this computer.
struct Running;

impl Processes for Running {
    fn stat(&self, pid: u32) -> Option<Stat> {
        Stat::read(pid)
    }

    fn tmux_clients(&self, server: u32, child: u32) -> Option<Vec<u32>> {
        tmux_client_pids(server, child)
    }
}

/// A search for the terminal that a process runs in.
struct Search<'a, P> {
    processes: &'a P,
    extra: &'a [String],
    /// The processes that aren't one. This keeps tmux clients that run inside
    /// each other's sessions from leading back to where we came from.
    visited: Vec<Visited>,
}

struct Visited {
    pid: u32,
    name: String,
    in_terminal: bool,
}

impl<'a, P: Processes> Search<'a, P> {
    fn new(processes: &'a P, extra: &'a [String]) -> Self {
        Self {
            processes,
            extra,
            visited: Vec::new(),
        }
    }

    /// The PID of the terminal that `pid` runs in, or that it is.
    fn above(&mut self, mut pid: u32) -> Option<u32> {
        let mut child = None;
        while !self.visited.iter().any(|v| v.pid == pid) {
            let stat = self.processes.stat(pid)?;
            let name = stat.name()?;
            debug!("looking for the terminal: process {pid} is {name:?}");
            if is_known_terminal(name) {
                return Some(pid);
            }
            if self.extra.iter().any(|t| is_name_of(t, name)) {
                return self.outermost(pid, stat);
            }
            let visited = Visited {
                pid,
                name: name.to_string(),
                in_terminal: stat.in_terminal(),
            };
            if is_tmux_server(name) {
                let Some(clients) = self.processes.tmux_clients(pid, child?) else {
                    self.visited.push(visited); // it may hang, so it isn't asked again
                    return None;
                };
                // Not every client has a terminal here: think of one over ssh.
                return clients.into_iter().find_map(|client| self.above(client));
            }
            self.visited.push(visited);
            child = Some(pid);
            pid = stat.parent()?;
        }
        None
    }

    /// The last process above `pid` that still has its name. An editor like VS Code
    /// runs its terminals in a helper process, but has its windows in the main one.
    /// Not for the terminals we know: one that opens another isn't its window.
    fn outermost(&self, mut pid: u32, stat: Stat) -> Option<u32> {
        let name = stat.name()?.to_string();
        let mut parent = stat.parent();
        // There can't be more, but PIDs are given out again while we look.
        for _ in 0..10 {
            let Some((above, stat)) = parent.and_then(|p| Some((p, self.processes.stat(p)?)))
            else {
                break;
            };
            if stat.name() != Some(&name) {
                break;
            }
            debug!("looking for the terminal: process {above} is {name:?} too");
            pid = above;
            parent = stat.parent();
        }
        Some(pid)
    }
}

/// The one line of `/proc/<pid>/stat`, which has all we want to know about a
/// process. proc(5) numbers its fields.
struct Stat(String);

impl Stat {
    /// `None` once the process is gone.
    fn read(pid: u32) -> Option<Self> {
        // The kernel can cut a name in the middle of a character.
        let line = fs::read(format!("/proc/{pid}/stat")).ok()?;
        Some(Self(String::from_utf8_lossy(&line).into_owned()))
    }

    /// Field 2, without the parentheses around it. The name can hold spaces and
    /// parentheses itself, but no later field does.
    fn name(&self) -> Option<&str> {
        let (before, _) = self.0.rsplit_once(')')?;
        Some(before.split_once('(')?.1)
    }

    /// A field after the name, so from 3 on.
    fn field<T: FromStr>(&self, number: usize) -> Option<T> {
        let (_, after_name) = self.0.rsplit_once(')')?;
        let index = number.checked_sub(3)?;
        after_name.split_whitespace().nth(index)?.parse().ok()
    }

    fn parent(&self) -> Option<u32> {
        self.field(4)
    }

    /// Whether it runs in a terminal window, known or not, or over ssh: whether its
    /// terminal is a pseudoterminal. The kernel's documentation has their numbers.
    fn in_terminal(&self) -> bool {
        let device: Option<u32> = self.field(7);
        device.is_some_and(|device| (136..144).contains(&((device >> 8) & 0xfff)))
    }

    fn threads(&self) -> Option<usize> {
        self.field(20)
    }

    /// When it started, in clock ticks since boot.
    fn start(&self) -> Option<u64> {
        self.field(22)
    }
}

/// How long the hook waits for one tmux command. An answer takes milliseconds,
/// so a server that needs longer hangs, and mustn't hold up Claude Code.
const HOOK_LIMIT: Duration = Duration::from_secs(1);

/// The same when the user goes to a session. Changing what tmux shows runs the
/// user's own tmux hooks first, which can take a while.
const SHOW_LIMIT: Duration = Duration::from_secs(10);

/// What `tmux <args>` prints.
fn tmux(args: &[&str], limit: Duration) -> Result<String> {
    let mut cmd = Command::new("tmux");
    // With an empty target, tmux would take the pane from here.
    cmd.args(args).env_remove("TMUX_PANE");
    let out = output_within(&mut cmd, limit).context("can't run tmux")?;
    ensure!(
        out.status.success(),
        "tmux: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
}

/// What `pick_clients` reads.
const CLIENT_FORMAT: &str = "#{session_id} #{client_activity} #{client_pid} #{client_name}";

/// The PIDs of the clients of the tmux server `server` to look for the terminal
/// of `child` from, best one first. The server started `child`. `None` when it
/// doesn't answer.
fn tmux_client_pids(server: u32, child: u32) -> Option<Vec<u32>> {
    // An empty target is the session used last.
    let target = tmux_target(server, child).unwrap_or_default();
    // One call asks for all of it, so a tmux that hangs costs the time limit once.
    let session = [
        "display-message",
        "-p",
        "-t",
        &target,
        "#{pid} #{session_id}",
    ];
    let clients = ["list-clients", "-F", CLIENT_FORMAT];
    let mut args = [&session[..], &[";"], &clients].concat();
    // Without it, tmux picks a server by itself: ours, or else the default one.
    let socket = listening_socket(server);
    if let Some(socket) = &socket {
        args.splice(..0, ["-S", socket]);
    }
    let answer = tmux(&args, HOOK_LIMIT).ok()?;
    let (first, clients) = answer.split_once('\n').unwrap_or((&answer, ""));
    // There is no session when the pane is gone.
    let (pid, session) = first.split_once(' ').unwrap_or((first, ""));
    if pid.parse() != Ok(server) {
        debug!("tmux server {pid:?} answered instead of {server}");
        return None; // another server's panes and sessions
    }
    let clients = pick_clients(clients, session);
    Some(clients.iter().map(|client| client.pid).collect())
}

/// Where the tmux server `server` started `child`: its pane or session.
fn tmux_target(server: u32, child: u32) -> Option<String> {
    let environ = fs::read(format!("/proc/{child}/environ")).unwrap_or_default();
    let environ = String::from_utf8_lossy(&environ);
    let theirs = |name: &str| {
        let mut variables = environ.split('\0').filter_map(|v| v.split_once('='));
        Some(variables.find(|(n, _)| *n == name)?.1.to_string())
    };
    let ours = |name: &str| std::env::var(name).ok();
    // Some programs overwrite their environment to change their title. Ours will
    // do as well, unless it is about another server: tmux may run inside tmux.
    target_in(theirs).or_else(|| {
        let tmux = ours("TMUX")?;
        let is_same = tmux.rsplit(',').nth(1)?.parse() == Ok(server);
        is_same.then(|| target_in(ours))?
    })
}

/// The pane in $TMUX_PANE. A popup has none: then the session, the last part of
/// $TMUX ("<socket>,<server pid>,<session>").
fn target_in(variable: impl Fn(&str) -> Option<String>) -> Option<String> {
    variable("TMUX_PANE")
        .filter(|pane| !pane.is_empty())
        .or_else(|| Some(format!("${}", variable("TMUX")?.rsplit_once(',')?.1)))
}

/// The path of the Unix socket that `pid` listens on.
fn listening_socket(pid: u32) -> Option<String> {
    let files = fs::read_dir(format!("/proc/{pid}/fd")).ok()?;
    let open: Vec<_> = files
        .filter_map(|f| fs::read_link(f.ok()?.path()).ok())
        .collect();
    let sockets = fs::read(format!("/proc/{pid}/net/unix")).ok()?;
    let sockets = String::from_utf8_lossy(&sockets); // every program's
    let path = sockets.lines().find_map(|line| {
        // "<address>: <references> <protocol> <flags> <type> <state> <inode> <path>"
        let (fields, path) = line.split_once(" /")?;
        let fields: Vec<_> = fields.split_whitespace().collect();
        let [_, _, _, "00010000", _, _, inode] = fields[..] else {
            return None; // it doesn't listen
        };
        let link = format!("socket:[{inode}]");
        open.iter()
            .any(|l| l.as_os_str() == link.as_str())
            .then(|| format!("/{path}"))
    })?;
    // A path that isn't UTF-8 can't be passed on.
    (!path.contains(char::REPLACEMENT_CHARACTER)).then_some(path)
}

/// A pane of a tmux server, as Claude Code's own environment names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TmuxPane {
    socket: String,
    pane: String,
}

impl TmuxPane {
    pub fn from_env() -> Option<TmuxPane> {
        // $TMUX is "<socket>,<server pid>,<session>".
        let tmux = std::env::var("TMUX").ok()?;
        let socket = tmux.rsplitn(3, ',').last().filter(|s| !s.is_empty())?;
        Some(TmuxPane {
            socket: socket.to_string(),
            pane: std::env::var("TMUX_PANE").ok().filter(|p| !p.is_empty())?,
        })
    }

    /// `tmux` on this pane's server.
    fn tmux(&self, args: &[&str]) -> Result<String> {
        tmux(&[&["-S", &self.socket], args].concat(), SHOW_LIMIT)
    }

    /// Make a client show this pane; returns the terminal which that runs in. It
    /// is the first of `pick_clients` that has one here: another may be over ssh.
    pub fn show(&self, extra: &[String]) -> Result<Option<u32>> {
        let session = self.tmux(&["display-message", "-p", "-t", &self.pane, "#{session_id}"])?;
        let clients = self.tmux(&["list-clients", "-F", CLIENT_FORMAT])?;
        let clients = pick_clients(&clients, &session);
        let first = clients
            .first()
            .context("that session's tmux isn't attached to any terminal")?;
        let mut search = Search::new(&Running, extra);
        let (client, terminal) = clients
            .iter()
            .find_map(|client| Some((client, Some(search.above(client.pid)?))))
            .unwrap_or((first, None));
        if !client.on_session {
            self.tmux(&["switch-client", "-c", client.name, "-t", &session])?;
        }
        self.tmux(&["select-window", "-t", &self.pane])?;
        self.tmux(&["select-pane", "-t", &self.pane])?;
        Ok(terminal)
    }
}

#[derive(Debug, PartialEq, Eq)]
struct TmuxClient<'a> {
    on_session: bool,
    /// When it was last used, in Unix seconds.
    activity: u64,
    pid: u32,
    name: &'a str,
}

/// The clients in `lines`, which has one of them per line in `CLIENT_FORMAT`:
/// those that show `session`, or all if none does. The one used last is first.
fn pick_clients<'a>(lines: &'a str, session: &str) -> Vec<TmuxClient<'a>> {
    let mut clients: Vec<_> = lines
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(4, ' ');
            Some(TmuxClient {
                on_session: parts.next()? == session,
                activity: parts.next()?.parse().ok()?,
                pid: parts.next()?.parse().ok()?,
                name: parts.next()?,
            })
        })
        .collect();
    if clients.iter().any(|c| c.on_session) {
        // A window with another session in it isn't the one to raise.
        clients.retain(|c| c.on_session);
    }
    clients.sort_by_key(|c| Reverse(c.activity));
    clients
}

/// The Claude process that runs this hook: the nearest ancestor that isn't a
/// shell, since hook commands are run through one.
pub fn claude_pid() -> Option<u32> {
    let mut pid = std::os::unix::process::parent_id();
    loop {
        let stat = Stat::read(pid)?;
        if !matches!(stat.name()?, "sh" | "bash" | "dash" | "zsh" | "fish") {
            return (pid > 1).then_some(pid);
        }
        pid = stat.parent()?;
    }
}

/// Clock ticks per second in /proc; Linux reports 100 on every architecture.
const TICKS: f64 = 100.0;

/// When `pid` started, in clock ticks since boot. `None` once it's gone.
pub fn start_ticks(pid: u32) -> Option<u64> {
    Stat::read(pid)?.start()
}

/// When `pid` started, in seconds since boot.
pub fn started_at(pid: u32) -> Option<f64> {
    start_ticks(pid).map(|t| t as f64 / TICKS)
}

/// Seconds since boot.
pub fn uptime() -> Option<f64> {
    fs::read_to_string("/proc/uptime")
        .ok()?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

/// The direct children of `pid`.
pub fn children(pid: u32) -> Vec<u32> {
    threads(pid)
        .into_iter()
        .filter_map(|t| fs::read_to_string(format!("/proc/{pid}/task/{t}/children")).ok())
        .flat_map(|c| {
            c.split_whitespace()
                .filter_map(|p| p.parse().ok())
                .collect::<Vec<u32>>()
        })
        .collect()
}

/// The threads of `pid`. The kernel can leave some out when a thread exits
/// during the listing, so list again until none is missing.
fn threads(pid: u32) -> HashSet<u32> {
    let mut found = HashSet::new();
    for _ in 0..20 {
        let Ok(listing) = fs::read_dir(format!("/proc/{pid}/task")) else {
            break;
        };
        let listed: HashSet<u32> = listing
            .flatten()
            .filter_map(|t| t.file_name().to_str()?.parse().ok())
            .collect();
        // In this order: a listed thread that's still alive now was also alive
        // when the kernel counted, so equal numbers mean the same threads.
        let count = Stat::read(pid).and_then(|s| s.threads()).unwrap_or(0);
        let alive = listed
            .iter()
            .filter(|t| fs::exists(format!("/proc/{pid}/task/{t}")).unwrap_or(false))
            .count();
        found.extend(listed);
        if alive >= count {
            break;
        }
    }
    found
}

/// The arguments `pid` was started with, joined by spaces.
pub fn command_line(pid: u32) -> Option<String> {
    let raw = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    Some(String::from_utf8_lossy(&raw).replace('\0', " "))
}

/// Whether a tmux client is showing the pane we run in, with that pane active.
/// Always true outside tmux. The terminal's title can't answer this: tmux
/// passes our marker on to it (with `allow-passthrough on`), but doesn't take
/// it back when the user switches to another tmux window or session.
///
/// This gates dropping an alert, so anything unclear (no `$TMUX_PANE`, tmux
/// fails) counts as not showing. With several clients attached, one of them
/// showing the pane is enough; we can't tell which one the user is looking at.
pub fn tmux_pane_is_showing() -> bool {
    if std::env::var_os("TMUX").is_none_or(|v| v.is_empty()) {
        return true;
    }
    let Ok(pane) = std::env::var("TMUX_PANE") else {
        return false;
    };
    // In a client's context, `pane_id` is the active pane of its current window.
    tmux(&["list-clients", "-F", "#{pane_id}"], HOOK_LIMIT)
        .is_ok_and(|shown| lists_pane(&shown, &pane))
}

/// Whether `pane` (e.g. `%3`) is one of the lines of `shown`.
fn lists_pane(shown: &str, pane: &str) -> bool {
    !pane.is_empty() && shown.lines().any(|line| line.trim() == pane)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::os::unix::ffi::OsStrExt;

    /// Made-up processes.
    #[derive(Default)]
    struct MadeUp {
        /// The PID, name and parent of each.
        processes: Vec<(u32, &'static str, u32)>,
        /// The clients of each tmux server. One that isn't here doesn't answer.
        clients: Vec<(u32, Vec<u32>)>,
        /// The tmux servers that were asked, and about which child.
        asked: RefCell<Vec<(u32, u32)>>,
    }

    impl Processes for MadeUp {
        fn stat(&self, pid: u32) -> Option<Stat> {
            let (_, name, parent) = self.processes.iter().find(|p| p.0 == pid)?;
            Some(Stat(format!("{pid} ({name}) S {parent}")))
        }

        fn tmux_clients(&self, server: u32, child: u32) -> Option<Vec<u32>> {
            self.asked.borrow_mut().push((server, child));
            let (_, clients) = self.clients.iter().find(|c| c.0 == server)?;
            Some(clients.clone())
        }
    }

    fn terminal_above(pid: u32, processes: &MadeUp) -> Option<u32> {
        Search::new(processes, &[]).above(pid)
    }

    #[test]
    fn the_terminal_is_the_nearest_one_above() {
        let processes = MadeUp {
            processes: vec![
                (1, "systemd", 0),
                (10, "gnome-terminal-", 1),
                (20, "kitty", 10),
                (30, "bash", 20),
                (40, "claude", 30),
            ],
            ..MadeUp::default()
        };
        assert_eq!(terminal_above(40, &processes), Some(20));
        assert_eq!(terminal_above(20, &processes), Some(20));
        assert_eq!(terminal_above(10, &processes), Some(10));
        assert_eq!(terminal_above(1, &processes), None);
    }

    #[test]
    fn the_search_ends_without_a_terminal() {
        let processes = MadeUp {
            processes: vec![
                (1, "systemd", 0),
                (2, "sshd", 1),
                (3, "claude", 2),
                // Its parent has just exited.
                (4, "claude", 99),
                // The kernel has no loops, but a PID can be given out again while
                // we look.
                (5, "own parent", 5),
                (6, "claude", 7),
                (7, "bash", 6),
            ],
            ..MadeUp::default()
        };
        for pid in [0, 3, 4, 5, 6, 99] {
            assert_eq!(terminal_above(pid, &processes), None, "{pid}");
        }
        assert_eq!(*processes.asked.borrow(), []);
    }

    #[test]
    fn an_extra_terminal_has_its_windows_in_the_outermost_process() {
        let processes = MadeUp {
            processes: vec![
                (1, "systemd", 0),
                (10, "code", 1),
                (11, "code", 10),
                (12, "zsh", 11),
                (13, "tmux: client", 12),
                // Opened from the terminal above it.
                (20, "foot", 1),
                (21, "foot", 20),
                (22, "code", 21),
                (30, "a-terminal-with", 1),
                // Neither can be, but the search must end.
                (40, "code", 40),
                (41, "code", 42),
                (42, "code", 41),
                (50, "tmux: server", 1),
                (51, "claude", 50),
            ],
            clients: vec![(50, vec![13])],
            ..MadeUp::default()
        };
        let extra = ["code", "a-terminal-with-a-long-name"].map(String::from);
        let above = |pid| Search::new(&processes, &extra).above(pid);
        for pid in [10, 11, 12, 51] {
            assert_eq!(above(pid), Some(10), "{pid}");
            assert_eq!(terminal_above(pid, &processes), None, "{pid}");
        }
        assert_eq!(above(21), Some(21));
        assert_eq!(above(22), Some(22));
        assert_eq!(above(30), Some(30));
        assert_eq!(above(40), Some(40));
        assert!(above(41).is_some());
        assert_eq!(full_name("a-terminal-with", &extra), extra[1]);
        assert_eq!(full_name("gnome-terminal-", &[]), "gnome-terminal-server");
        assert_eq!(full_name("code", &[]), "code");
    }

    #[test]
    fn a_pseudoterminal_is_a_terminal_and_the_console_is_not() {
        let in_terminal = |device: u32| Stat(format!("7 (a) S 1 7 7 {device} 7")).in_terminal();
        // As stat(1) and /proc have them: /dev/pts/3, /dev/pts/300, and no
        // terminal, /dev/tty2, /dev/ttyS0.
        assert!([34819, 1_083_436].map(in_terminal).iter().all(|t| *t));
        assert!(![0, 1026, 1088].map(in_terminal).iter().any(|t| *t));
    }

    #[test]
    fn in_tmux_the_terminal_is_above_a_client() {
        let processes = MadeUp {
            processes: vec![
                (1, "systemd", 0),
                (10, "tmux: server", 1),
                (11, "bash", 10),
                (12, "claude", 11),
                (20, "sshd", 1),
                (21, "tmux: client", 20),
                (30, "kitty", 1),
                (31, "tmux: client", 30),
                (40, "foot", 1),
                (41, "tmux: client", 40),
            ],
            // The best one runs over ssh, so it has no terminal here.
            clients: vec![(10, vec![21, 31, 41])],
            ..MadeUp::default()
        };
        assert_eq!(terminal_above(12, &processes), Some(30));
        assert_eq!(*processes.asked.borrow(), [(10, 11)]);
        // There is no pane to ask about.
        assert_eq!(terminal_above(10, &processes), None);
    }

    #[test]
    fn tmux_clients_inside_each_others_sessions_are_no_endless_loop() {
        let mut processes = MadeUp {
            processes: vec![
                (1, "systemd", 0),
                (10, "tmux: server", 1),
                (11, "claude", 10),
                (12, "tmux: client", 10),
                (20, "tmux: server", 1),
                (21, "tmux: client", 20),
                (30, "kitty", 1),
                (31, "tmux: client", 30),
            ],
            clients: vec![(10, vec![21]), (20, vec![12])],
            ..MadeUp::default()
        };
        assert_eq!(terminal_above(11, &processes), None);
        // The way out can be another client of the outer one.
        processes.clients = vec![(10, vec![21]), (20, vec![12, 31])];
        assert_eq!(terminal_above(11, &processes), Some(30));
    }

    #[test]
    fn a_tmux_that_does_not_answer_is_asked_once() {
        let processes = MadeUp {
            processes: vec![
                (10, "tmux: server", 1),
                (11, "tmux: client", 10),
                (12, "tmux: client", 10),
                (20, "tmux: server", 1),
                (21, "claude", 20),
            ],
            clients: vec![(20, vec![11, 12])],
            ..MadeUp::default()
        };
        assert_eq!(terminal_above(21, &processes), None);
        assert_eq!(*processes.asked.borrow(), [(20, 21), (10, 11)]);
    }

    #[test]
    fn a_tmux_target_is_a_pane_or_else_a_session() {
        let target = |tmux: Option<&str>, pane: Option<&str>| {
            target_in(|name| if name == "TMUX" { tmux } else { pane }.map(str::to_string))
        };
        let tmux = Some("/tmp/a,b/default,42,7");
        assert_eq!(target(tmux, Some("%3")).as_deref(), Some("%3"));
        assert_eq!(target(None, Some("%3")).as_deref(), Some("%3"));
        assert_eq!(target(tmux, None).as_deref(), Some("$7"));
        assert_eq!(target(tmux, Some("")).as_deref(), Some("$7"));
        assert_eq!(target(Some(""), None), None);
        assert_eq!(target(None, None), None);
    }

    #[test]
    fn a_tmux_target_comes_from_the_process_itself() {
        let mut child = Command::new("sleep")
            .arg("30")
            .envs([("TMUX", "/tmp/inner,1,2"), ("TMUX_PANE", "%inner")])
            .spawn()
            .unwrap();
        // The child is still our own image until it has exec'd.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut target = None;
        while target.as_deref() != Some("%inner") && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
            target = tmux_target(1, child.id());
        }
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(target.as_deref(), Some("%inner"));
    }

    #[test]
    fn finds_the_socket_a_process_listens_on() {
        let dir = std::env::temp_dir().join(format!("cf socket {}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a, b");
        let odd = dir.join(std::ffi::OsStr::from_bytes(b"caf\xe9"));
        let found = [&path, &odd].map(|path| {
            let _listener = std::os::unix::net::UnixListener::bind(path).unwrap();
            listening_socket(std::process::id())
        });
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found, [path.to_str().map(str::to_string), None]);
        assert_eq!(listening_socket(std::process::id()), None);
    }

    #[test]
    fn picks_the_clients_on_the_panes_session_or_else_all() {
        let clients = "$0 50 11 /dev/pts/1\n$1 10 12 /dev/pts/2\n$1 20 13 a name\nodd";
        let pids = |session| -> Vec<(u32, bool)> {
            let picked = pick_clients(clients, session);
            picked.iter().map(|c| (c.pid, c.on_session)).collect()
        };
        assert_eq!(pids("$1"), [(13, true), (12, true)]);
        assert_eq!(pids("$0"), [(11, true)]);
        assert_eq!(pids(""), [(11, false), (13, false), (12, false)]);
        assert_eq!(pick_clients(clients, "$1")[0].name, "a name");
        assert_eq!(pick_clients("", "$1"), []);
    }

    #[test]
    fn stat_survives_odd_process_names() {
        // Every field holds its own number, as proc(5) counts them.
        let rest = "S 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24";
        let stat = Stat(format!("42 (a) b (c)) {rest}\n"));
        assert_eq!(stat.name(), Some("a) b (c)"));
        assert_eq!(stat.parent(), Some(4));
        assert_eq!(stat.threads(), Some(20));
        assert_eq!(stat.start(), Some(22));
        assert_eq!(stat.field::<u32>(2), None);

        let garbage = Stat("garbage".into());
        assert_eq!(garbage.name(), None);
        assert_eq!(garbage.start(), None);
    }

    #[test]
    fn stat_of_a_real_process() {
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let parent = Stat::read(child.id()).and_then(|s| s.parent());
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(parent, Some(std::process::id()));
        assert!(Stat::read(child.id()).is_none());
    }

    #[test]
    fn finds_a_child_while_older_threads_exit() {
        // The kernel lists threads from old to new, so the child has to belong
        // to a thread that's newer than the ones that exit.
        let missed: usize = (0..40)
            .map(|_| {
                let stop = std::sync::Barrier::new(33);
                std::thread::scope(|s| {
                    for _ in 0..32 {
                        s.spawn(|| stop.wait());
                    }
                    s.spawn(|| {
                        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
                        stop.wait();
                        let missed = (0..50)
                            .filter(|_| !children(std::process::id()).contains(&child.id()))
                            .count();
                        child.kill().unwrap();
                        child.wait().unwrap();
                        missed
                    })
                    .join()
                    .unwrap()
                })
            })
            .sum();
        assert_eq!(missed, 0);
    }

    #[test]
    fn finds_a_child_and_its_command_line() {
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let pid = child.id();
        let found = children(std::process::id()).contains(&pid);
        let started = started_at(pid).unwrap();
        // The child is still our own image until it has exec'd.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while command_line(pid).as_deref() != Some("sleep 30 ")
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let command = command_line(pid);
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(found);
        assert!((uptime().unwrap() - started).abs() < 10.0);
        assert_eq!(command.as_deref(), Some("sleep 30 "));
        assert_eq!(start_ticks(pid), None);
    }

    #[test]
    fn lists_pane_matches_whole_ids_only() {
        assert!(lists_pane("%1\n%3\n", "%3"));
        assert!(!lists_pane("%31\n", "%3"));
        assert!(!lists_pane("", "%3")); // no client attached
        assert!(!lists_pane("\n", ""));
    }

    #[test]
    fn matches_exact_terminal_names() {
        assert!(is_known_terminal("kitty"));
        assert!(is_known_terminal("alacritty"));
        assert!(is_known_terminal("gnome-terminal-server"));
        assert!(is_known_terminal("xfce4-terminal"));
        assert!(is_known_terminal("st"));
        // As seen in GNOME 50. Above the shell is `ptyxis-agent`, then `ptyxis`.
        assert!(is_known_terminal("kgx"));
        assert!(is_known_terminal("ptyxis"));
        assert!(!is_known_terminal("ptyxis-agent"));
        assert!(is_known_terminal("ghostty"));
    }

    #[test]
    fn matches_15char_truncated_gnome_terminal_server() {
        // The name in /proc is truncated to 15 chars (TASK_COMM_LEN), so
        // "gnome-terminal-server" (21) becomes "gnome-terminal-" (15). The
        // truncation-aware match must still recognize it. This is the exact
        // regression the 15-char clause in is_known_terminal fixes.
        assert_eq!("gnome-terminal-".len(), 15);
        assert!(is_known_terminal("gnome-terminal-"));
    }

    #[test]
    fn rejects_non_terminals() {
        assert!(!is_known_terminal("bash"));
        assert!(!is_known_terminal("zsh"));
        assert!(!is_known_terminal("node"));
        assert!(!is_known_terminal("claude-focus"));
        assert!(!is_known_terminal(""));
    }

    #[test]
    fn truncation_clause_only_fires_at_15_chars() {
        // A non-15-char prefix of a known terminal must NOT match — only a
        // genuinely truncated 15-char comm name may use the prefix rule.
        // (Note: "gnome-terminal" itself is an exact KNOWN_TERMINALS entry, so
        // it legitimately matches; use prefixes that are NOT exact entries.)
        assert!(!is_known_terminal("gnome")); // 5-char prefix
        assert!(!is_known_terminal("gnome-termina")); // 13-char prefix, not an exact entry
        assert!(!is_known_terminal("alacritt")); // 8-char prefix of "alacritty"
    }

    #[test]
    fn extension_accepts_the_same_terminals() {
        // A terminal only the binary knows would be found here and then refused
        // by the extension, silently breaking auto-focus for it.
        let js = include_str!("../extension/windowMatch.js");
        let list = js
            .split_once("const KNOWN_TERMINALS = [")
            .and_then(|(_, rest)| rest.split_once("];"))
            .expect("windowMatch.js defines KNOWN_TERMINALS")
            .0;
        let names: Vec<&str> = list
            .split(',')
            .map(|s| s.trim().trim_matches('\''))
            .filter(|s| !s.is_empty())
            .collect();
        assert_eq!(names, KNOWN_TERMINALS);
    }

    #[test]
    fn only_the_tmux_server_is_one() {
        assert!(is_tmux_server("tmux: server"));
        for name in ["tmux: client", "tmux", "tmuxinator", "bash", ""] {
            assert!(!is_tmux_server(name), "{name:?}");
        }
    }
}
