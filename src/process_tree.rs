use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::process::Command;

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
];

/// Whether a `/proc` comm name identifies a known terminal emulator.
///
/// The `/proc/<pid>/status` `Name` field is truncated to 15 chars
/// (`TASK_COMM_LEN`), so `gnome-terminal-server` (21 chars) arrives as
/// `gnome-terminal-` (15). Match on exact equality, OR — when the name is
/// exactly 15 chars (i.e. possibly truncated) — when a known terminal name
/// starts with it.
fn is_known_terminal(name: &str) -> bool {
    KNOWN_TERMINALS
        .iter()
        .any(|t| name == *t || (name.len() == 15 && t.starts_with(name)))
}

/// Whether a `/proc` comm name identifies the tmux server/client process. The
/// comm name is `"tmux: server"` / `"tmux: client"`, so the colon distinguishes
/// it from unrelated names like `tmuxinator`.
fn is_tmux(name: &str) -> bool {
    name.starts_with("tmux:")
}

/// Walk the process tree from the current process upward to find the terminal PID.
/// Tmux-aware: if we encounter a tmux server, we find the client PID and continue from there.
pub fn find_terminal_pid() -> Option<u32> {
    let start_pid = std::process::id();
    let mut visited = HashSet::new();
    walk_tree(start_pid, &mut visited)
}

/// The terminal that `pid` runs in.
pub fn terminal_pid_from(pid: u32) -> Option<u32> {
    walk_tree(pid, &mut HashSet::new())
}

fn walk_tree(start_pid: u32, visited: &mut HashSet<u32>) -> Option<u32> {
    let mut pid = start_pid;

    loop {
        if !visited.insert(pid) {
            // Already visited this PID — cycle detected
            return None;
        }

        let name = read_proc_name(pid)?;

        // Check if this is a known terminal (truncation-aware — see is_known_terminal).
        if is_known_terminal(&name) {
            return Some(pid);
        }

        // Tmux-aware: if we hit the tmux server, find the client PID
        if is_tmux(&name) {
            if let Some(client_pid) = find_tmux_client_pid() {
                if let Some(result) = walk_tree(client_pid, visited) {
                    return Some(result);
                }
            }
            // If tmux path didn't find a terminal, continue up from the server's parent
        }

        // Move to parent
        let ppid = read_ppid(pid)?;
        if ppid == 0 || ppid == pid {
            return None;
        }
        pid = ppid;
    }
}

fn read_proc_name(pid: u32) -> Option<String> {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    for line in status.lines() {
        if let Some(name) = line.strip_prefix("Name:\t") {
            return Some(name.trim().to_string());
        }
    }
    None
}

fn read_ppid(pid: u32) -> Option<u32> {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    for line in status.lines() {
        if let Some(ppid_str) = line.strip_prefix("PPid:\t") {
            return ppid_str.trim().parse().ok();
        }
    }
    None
}

fn find_tmux_client_pid() -> Option<u32> {
    // Try session-aware lookup first via $TMUX_PANE
    if let Ok(pane) = std::env::var("TMUX_PANE") {
        if let Some(pid) = find_tmux_client_for_pane(&pane) {
            return Some(pid);
        }
    }

    // Fallback: first client from any session
    let output = Command::new("tmux")
        .args(["list-clients", "-F", "#{client_pid}"])
        .output()
        .ok()?;

    if !output.status.success() {
        return None;
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout.lines().next()?.trim().parse().ok()
}

fn find_tmux_client_for_pane(pane: &str) -> Option<u32> {
    // Get the session ID for this pane
    let session_output = Command::new("tmux")
        .args(["display-message", "-p", "-t", pane, "#{session_id}"])
        .output()
        .ok()?;

    if !session_output.status.success() {
        return None;
    }

    let session_id = String::from_utf8_lossy(&session_output.stdout)
        .trim()
        .to_string();

    if session_id.is_empty() {
        return None;
    }

    // List clients attached to this specific session
    let client_output = Command::new("tmux")
        .args(["list-clients", "-t", &session_id, "-F", "#{client_pid}"])
        .output()
        .ok()?;

    if !client_output.status.success() {
        return None;
    }

    let stdout = String::from_utf8_lossy(&client_output.stdout);
    stdout.lines().next()?.trim().parse().ok()
}

/// A pane of a tmux server, as Claude Code's own environment names it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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

    fn tmux(&self, args: &[&str]) -> Result<String, String> {
        let out = Command::new("tmux")
            .args(["-S", &self.socket])
            .args(args)
            .output()
            .map_err(|e| format!("can't run tmux: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "tmux: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
    }

    /// Make a client show this pane; returns that client's PID. Prefers a
    /// client that is already on the pane's session, then the one used last.
    pub fn show(&self) -> Result<u32, String> {
        let session = self.tmux(&["display-message", "-p", "-t", &self.pane, "#{session_id}"])?;
        let clients = self.tmux(&[
            "list-clients",
            "-F",
            "#{session_id} #{client_activity} #{client_pid} #{client_name}",
        ])?;
        let client = pick_client(&clients, &session)
            .ok_or("that session's tmux isn't attached to any terminal")?;
        if !client.on_session {
            self.tmux(&["switch-client", "-c", client.name, "-t", &session])?;
        }
        self.tmux(&["select-window", "-t", &self.pane])?;
        self.tmux(&["select-pane", "-t", &self.pane])?;
        Ok(client.pid)
    }
}

#[derive(Debug, PartialEq)]
struct TmuxClient<'a> {
    pid: u32,
    name: &'a str,
    on_session: bool,
}

/// Pick from `list-clients` lines of "<session> <activity> <pid> <name>".
fn pick_client<'a>(lines: &'a str, session: &str) -> Option<TmuxClient<'a>> {
    lines
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(4, ' ');
            let on_session = parts.next()? == session;
            let activity: u64 = parts.next()?.parse().ok()?;
            let pid = parts.next()?.parse().ok()?;
            let name = parts.next()?;
            Some((
                (on_session, activity),
                TmuxClient {
                    pid,
                    name,
                    on_session,
                },
            ))
        })
        .max_by_key(|(rank, _)| *rank)
        .map(|(_, client)| client)
}

/// The Claude process that runs this hook: the nearest ancestor that isn't a
/// shell, since hook commands are run through one.
pub fn claude_pid() -> Option<u32> {
    let mut pid = std::os::unix::process::parent_id();
    while matches!(
        read_proc_name(pid)?.as_str(),
        "sh" | "bash" | "dash" | "zsh" | "fish"
    ) {
        pid = read_ppid(pid)?;
    }
    (pid > 1).then_some(pid)
}

/// Clock ticks per second in /proc; Linux reports 100 on every architecture.
const TICKS: f64 = 100.0;

/// When `pid` started, in clock ticks since boot. `None` once it's gone.
pub fn start_ticks(pid: u32) -> Option<u64> {
    stat_start(&fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
}

/// Field 22 of /proc/<pid>/stat. The name in field 2 can hold spaces and
/// parentheses, so count from the last ')'.
fn stat_start(stat: &str) -> Option<u64> {
    stat.rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(19)?
        .parse()
        .ok()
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
        let count = thread_count(pid);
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

/// Field 20 of /proc/<pid>/stat; 0 once it's gone.
fn thread_count(pid: u32) -> usize {
    fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|s| {
            s.rsplit_once(')')?
                .1
                .split_whitespace()
                .nth(17)?
                .parse()
                .ok()
        })
        .unwrap_or(0)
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
    Command::new("tmux")
        .args(["list-clients", "-F", "#{pane_id}"])
        .output()
        .is_ok_and(|o| o.status.success() && lists_pane(&String::from_utf8_lossy(&o.stdout), &pane))
}

/// Whether `pane` (e.g. `%3`) is one of the lines of `shown`.
fn lists_pane(shown: &str, pane: &str) -> bool {
    !pane.is_empty() && shown.lines().any(|line| line.trim() == pane)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pick_client_prefers_the_panes_session_then_the_last_used() {
        let clients = "$0 50 11 /dev/pts/1\n$1 10 12 /dev/pts/2\n$1 20 13 /dev/pts/3";
        let pid = |session| pick_client(clients, session).map(|c| (c.pid, c.on_session));
        assert_eq!(pid("$1"), Some((13, true)));
        assert_eq!(pid("$0"), Some((11, true)));
        assert_eq!(pid("$9"), Some((11, false)));
        assert_eq!(pick_client("", "$1"), None);
    }

    #[test]
    fn stat_start_survives_odd_process_names() {
        let rest = "S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 777 20";
        assert_eq!(stat_start(&format!("42 (a) b (c)) {rest}")), Some(777));
        assert_eq!(stat_start("garbage"), None);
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
    }

    #[test]
    fn matches_15char_truncated_gnome_terminal_server() {
        // /proc Name is truncated to 15 chars (TASK_COMM_LEN), so
        // "gnome-terminal-server" (21) becomes "gnome-terminal-" (15). The
        // truncation-aware match must still recognize it. This is the exact
        // regression the 15-char clause fixes (process_tree.rs:49-51).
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
    fn detects_tmux_server_and_clients() {
        assert!(is_tmux("tmux: server"));
        assert!(is_tmux("tmux: client"));
    }

    #[test]
    fn rejects_non_tmux_names() {
        assert!(!is_tmux("tmux")); // bare name has no colon — not the server/client comm
        assert!(!is_tmux("tmuxinator"));
        assert!(!is_tmux("bash"));
        assert!(!is_tmux(""));
    }
}
