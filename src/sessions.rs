//! Which Claude Code sessions are waiting for the user.
//!
//! Claude Code's hooks tell us when a session asks for something and when it
//! moves on. Each session has one small JSON file in
//! `$XDG_RUNTIME_DIR/claude-focus/sessions/`, which only the user can read and
//! which is gone at logout. The GNOME extension watches that directory and asks
//! `claude-focus list --json` what to show.
//!
//! What the hooks really send (recorded with Claude Code 2.1.357, see #71):
//! - A permission prompt sends PermissionRequest at once and Notification about
//!   6 s later, if it's still open. We don't wait for that: the hook leaves a
//!   process behind that looks again after `alert_delay_ms`, then lists the
//!   session and alerts. Prompts answered right away thus never show up.
//! - That Notification doesn't say which request it is about.
//! - Claude's own questions are permission prompts too, for `AskUserQuestion`.
//! - Approving sends nothing until the tool has run (see `is_running`).
//! - A subagent's request stays open while the main session goes on, so
//!   requests are kept per agent.

use anyhow::{bail, ensure, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::claude_settings::ClaudeSettings;
use crate::config::Config;
use crate::debug_log::debug;
use crate::dirs::{self, create_private};
use crate::notification::NotificationType;
use crate::output::outln;
use crate::process_tree::{self, TmuxPane};
use crate::text::{one_line, project_name};
use crate::HookInput;

/// Bumped when the shape of `list --json` changes incompatibly.
const API_VERSION: u32 = 1;

/// The hook events that tracking needs, besides `Notification`.
pub const TRACKING_EVENTS: [&str; 9] = [
    "UserPromptSubmit",
    "PermissionRequest",
    "PostToolUse",
    "PostToolUseFailure",
    "PostToolBatch",
    "Stop",
    "SubagentStop",
    "Interrupt",
    "SessionEnd",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Reason {
    Permission,
    Question,
    Plan,
    Finished,
}

impl Reason {
    fn label(self) -> &'static str {
        match self {
            Reason::Permission => "Needs permission",
            Reason::Question => "Has a question",
            Reason::Plan => "Has a plan to review",
            Reason::Finished => "Finished, waiting for you",
        }
    }
}

/// Something Claude asked for and hasn't got an answer to yet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Request {
    /// The subagent that asked; `None` for the main session.
    agent: Option<String>,
    /// The tool it wants to run; `None` when only a Notification told us.
    tool: Option<String>,
    /// Hash of the tool's input, to recognise its PostToolUse.
    input: u64,
    reason: Reason,
    detail: Option<String>,
    /// For Bash: the start of what `squash` makes of the command, to find its
    /// process.
    command: Option<String>,
    /// When it was asked, in Unix seconds and in seconds since boot.
    since: u64,
    uptime: f64,
    /// Whether it has been open long enough to list: `alert_delay_ms` has
    /// passed, or Claude Code has sent a Notification.
    notified: bool,
    /// We alerted for it, and its Notification is still to come.
    #[serde(default)]
    alerted: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Session {
    id: String,
    cwd: Option<String>,
    /// The Claude process and its start time, so a reused PID isn't mistaken
    /// for it.
    pid: Option<u32>,
    pid_start: Option<u64>,
    tmux: Option<TmuxPane>,
    /// When the user last sent a prompt (Unix milliseconds).
    prompted_at: Option<u64>,
    requests: Vec<Request>,
    /// Finished, and Claude Code said it's waiting for the next message.
    idle: bool,
    stopped_at: Option<u64>,
    last_message: Option<String>,
}

impl Session {
    fn clear_agent(&mut self, agent: Option<&str>) {
        self.requests.retain(|r| r.agent.as_deref() != agent);
    }

    /// Whether its Claude is still running, as far as we can tell.
    fn alive(&self) -> bool {
        match (self.pid, self.pid_start) {
            (Some(pid), Some(start)) => process_tree::start_ticks(pid) == Some(start),
            _ => true,
        }
    }
}

/// The current time, passed in so the state changes stay testable.
#[derive(Clone, Copy)]
struct Now {
    unix_ms: u64,
    uptime: f64,
}

impl Now {
    fn read() -> Now {
        Now {
            unix_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            uptime: process_tree::uptime().unwrap_or(0.0),
        }
    }
    fn unix(self) -> u64 {
        self.unix_ms / 1000
    }
}

/// Update `s` for one hook event.
fn apply(s: &mut Session, input: &HookInput, now: Now) {
    let agent = input.agent_id.as_deref();
    match input.hook_event_name.as_deref().unwrap_or("Notification") {
        "UserPromptSubmit" => {
            s.idle = false;
            // Claude Code also submits prompts of its own, when a background
            // agent is done. Another agent's dialog can be open then; it can't
            // be when the user has typed a prompt.
            let typed = !input
                .prompt
                .as_deref()
                .unwrap_or("")
                .trim_start()
                .starts_with("<task-notification>");
            if typed {
                s.requests.clear();
                s.prompted_at = Some(now.unix_ms);
            } else {
                s.clear_agent(None);
            }
        }
        "PermissionRequest" => {
            s.idle = false;
            let request = new_request(input, now);
            s.requests
                .retain(|r| (&r.agent, r.input) != (&request.agent, request.input));
            s.requests.push(request);
        }
        "PostToolUse" | "PostToolUseFailure" => {
            let hash = hash_input(input);
            let same_tool = |r: &Request| r.agent.as_deref() == agent && r.tool == input.tool_name;
            // The input can differ from the request's: the answers are added to
            // AskUserQuestion's. If only one request is for this tool, it's it.
            let only_one = s.requests.iter().filter(|r| same_tool(r)).count() == 1;
            s.requests.retain(|r| {
                let done = same_tool(r) && (only_one || r.input == hash);
                let unnamed = r.tool.is_none() && agent.is_none();
                !(done || unnamed)
            });
        }
        "PostToolBatch" | "SubagentStop" => s.clear_agent(agent),
        "Interrupt" => s.requests.clear(),
        "Stop" => {
            s.clear_agent(None);
            s.idle = false;
            s.stopped_at = Some(now.unix());
            s.last_message = input.last_assistant_message.as_deref().and_then(summary);
        }
        "Notification" => match &input.notification_type {
            Some(NotificationType::PermissionPrompt) => {
                notify_requests(s, input, Reason::Permission, now);
            }
            Some(NotificationType::ElicitationDialog | NotificationType::ElicitationUrlDialog) => {
                notify_requests(s, input, Reason::Question, now);
            }
            Some(NotificationType::ElicitationComplete | NotificationType::ElicitationResponse) => {
                s.requests.retain(|r| r.tool.is_some());
            }
            Some(NotificationType::IdlePrompt) => s.idle = true,
            Some(NotificationType::AuthSuccess | NotificationType::Other(_)) | None => {}
        },
        _ => {}
    }
}

/// Mark the open requests as notified. With none (a prompt that isn't for a
/// tool, such as an MCP server's form), add one from the Notification itself.
fn notify_requests(s: &mut Session, input: &HookInput, reason: Reason, now: Now) {
    if s.requests.is_empty() {
        s.requests.push(Request {
            agent: None,
            tool: None,
            input: 0,
            reason,
            // The permission message only repeats that permission is needed.
            detail: (reason == Reason::Question)
                .then(|| input.message.as_deref().and_then(summary))
                .flatten(),
            command: None,
            since: now.unix(),
            uptime: now.uptime,
            notified: true,
            alerted: false,
        });
    }
    for r in &mut s.requests {
        r.notified = true;
    }
}

fn new_request(input: &HookInput, now: Now) -> Request {
    let tool = input.tool_name.as_deref().unwrap_or("");
    let args = input.tool_input.as_ref().unwrap_or(&Value::Null);
    Request {
        agent: input.agent_id.clone(),
        tool: input.tool_name.clone(),
        input: hash_input(input),
        reason: match tool {
            "AskUserQuestion" => Reason::Question,
            "ExitPlanMode" => Reason::Plan,
            _ => Reason::Permission,
        },
        detail: describe(tool, args, input.cwd.as_deref()),
        command: (tool == "Bash")
            .then(|| args["command"].as_str())
            .flatten()
            .map(|c| squash(c).chars().take(SQUASHED_MAX).collect::<String>())
            .filter(|c| !c.is_empty()),
        since: now.unix(),
        uptime: now.uptime,
        notified: false,
        alerted: false,
    }
}

/// The requests in `s` that have been open for `delay` seconds are due: list
/// them. Returns whether to alert as well; if so, marks the request it is for.
fn claim(s: &mut Session, delay: f64, now: Now, running: impl Fn(&Request) -> bool) -> bool {
    let open: Vec<bool> = s.requests.iter().map(|r| !running(r)).collect();
    let mut first_due = None;
    for (i, r) in s.requests.iter_mut().enumerate() {
        // Both times are rounded to 10 ms.
        if open[i] && !r.notified && now.uptime - r.uptime >= delay - 0.05 {
            r.notified = true;
            first_due.get_or_insert(i);
        }
    }
    // Behind an older request, this one's dialog isn't on screen yet, and the
    // user knows about the older one. Its own Notification will alert.
    match first_due {
        Some(i) if !open[..i].contains(&true) => {
            s.requests[i].alerted = true;
            true
        }
        _ => false,
    }
}

/// Whether the permission Notification that just came is one we already alerted
/// for. It doesn't say what it is about, so with any other request open, say no:
/// alerting twice beats missing one. Each alert answers for one Notification.
fn take_alerted(s: &mut Session, running: impl Fn(&Request) -> bool) -> bool {
    let mut open = s.requests.iter().filter(|r| !running(r)).peekable();
    let taken = open.peek().is_some() && open.all(|r| r.alerted);
    if taken {
        s.requests.iter_mut().for_each(|r| r.alerted = false);
    }
    taken
}

fn hash_input(input: &HookInput) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    // The order of an object's keys makes no difference to its hash.
    input.tool_input.hash(&mut h);
    h.finish()
}

/// One line saying what the tool is about to do.
fn describe(tool: &str, args: &Value, cwd: Option<&str>) -> Option<String> {
    let arg = |key: &str| args[key].as_str().filter(|s| !s.trim().is_empty());
    let text = match tool {
        "Bash" => arg("command")?.to_string(),
        "AskUserQuestion" => {
            let first = args["questions"][0]["question"].as_str()?;
            match args["questions"].as_array().map_or(0, Vec::len) {
                0 | 1 => first.to_string(),
                n => format!("{first} (+{} more)", n - 1),
            }
        }
        "ExitPlanMode" => return arg("plan").and_then(summary),
        _ => {
            // mcp__server__tool reads better as "server: tool".
            let name = match tool.strip_prefix("mcp__").and_then(|t| t.split_once("__")) {
                Some((server, t)) => format!("{server}: {t}"),
                None => tool.to_string(),
            };
            let subject = [
                "file_path",
                "notebook_path",
                "url",
                "query",
                "skill",
                "path",
            ]
            .iter()
            .find_map(|key| arg(key));
            match subject {
                Some(s) => {
                    let short = cwd
                        .and_then(|c| s.strip_prefix(c))
                        .and_then(|rest| rest.strip_prefix('/'))
                        .unwrap_or(s);
                    format!("{name} {short}")
                }
                None => name,
            }
        }
    };
    one_line(&text)
}

/// The first line of a Markdown text that says something, without its markup.
fn summary(text: &str) -> Option<String> {
    text.lines()
        .map(|l| {
            l.trim_start_matches(|c: char| "#>*-`| \t".contains(c))
                .replace("**", "")
                .replace('`', "")
        })
        .find(|l| l.chars().any(char::is_alphanumeric))
        .and_then(|l| one_line(&l))
}

/// A shell command without quotes, backslashes and whitespace, so it can be
/// found in the command line Claude Code builds around it, quoted again.
fn squash(command: &str) -> String {
    command
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '\'' | '"' | '\\'))
        .collect()
}

/// How much of a squashed command to keep, in characters. Enough to recognise
/// it by.
const SQUASHED_MAX: usize = 300;

/// Whether Claude has already started the command it asked about. Approving a
/// prompt sends no event until the command ends, so without this a long build
/// would look like it's still waiting for permission.
fn is_running(s: &Session, r: &Request) -> bool {
    let (Some(pid), Some(command)) = (s.pid, r.command.as_deref()) else {
        return false;
    };
    process_tree::children(pid).into_iter().any(|child| {
        process_tree::started_at(child).is_some_and(|t| t >= r.uptime)
            && process_tree::command_line(child).is_some_and(|c| squash(&c).contains(command))
    })
}

/// What a session is waiting for.
#[derive(Debug, PartialEq, Eq)]
struct Waiting<'a> {
    reason: Reason,
    detail: Option<&'a str>,
    /// Unix seconds.
    since: u64,
}

/// What `s` is waiting for, if it is. `running` tells whether a request's
/// command has started, which means it was approved.
fn waiting(s: &Session, running: impl Fn(&Request) -> bool) -> Option<Waiting<'_>> {
    let open = s
        .requests
        .iter()
        .filter(|r| r.notified && !running(r))
        .min_by_key(|r| r.since);
    if let Some(r) = open {
        return Some(Waiting {
            reason: r.reason,
            detail: r.detail.as_deref(),
            since: r.since,
        });
    }
    s.idle.then(|| Waiting {
        reason: Reason::Finished,
        detail: s.last_message.as_deref(),
        since: s.stopped_at.unwrap_or(0),
    })
}

// ---- Files ------------------------------------------------------------------

/// `$XDG_RUNTIME_DIR/claude-focus`, or the same under `/run/user/<uid>` when
/// the variable is missing. `None` without a private runtime directory; we
/// don't fall back to a shared one like /tmp.
pub fn base_dir() -> Option<PathBuf> {
    let dir = match dirs::from_env("XDG_RUNTIME_DIR") {
        Some(dir) => dir,
        None => {
            let uid = fs::metadata("/proc/self").ok()?.uid();
            PathBuf::from(format!("/run/user/{uid}"))
        }
    };
    if !dir.is_absolute() || !dir.is_dir() {
        debug!("sessions and alerts aren't tracked: there is no folder {dir:?}");
        return None;
    }
    Some(dir.join("claude-focus"))
}

fn sessions_dir(base: &Path) -> PathBuf {
    base.join("sessions")
}

/// The file of session `id`. `None` for an id that isn't safe as a file name.
fn session_file(base: &Path, id: &str) -> Option<PathBuf> {
    let safe = !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    safe.then(|| sessions_dir(base).join(format!("{id}.json")))
}

fn read_session(path: &Path) -> Option<Session> {
    serde_json::from_str(&fs::read_to_string(path).ok()?)
        .inspect_err(|e| debug!("can't use {path:?}: {e}"))
        .ok()
}

/// Write via a temp file outside the watched directory, so the extension sees
/// one event and never half a file.
fn write_session(base: &Path, path: &Path, s: &Session) -> std::io::Result<()> {
    let tmp = base.join(format!(".session.{}.tmp", std::process::id()));
    let result = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|f| Ok(serde_json::to_writer(f, s)?))
        .and_then(|()| fs::rename(&tmp, path));
    if let Err(e) = &result {
        debug!("can't write {path:?}: {e}");
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Hold the lock that hooks take to change a file in `base`: a subagent's and the
/// main session's can run at the same time. Gives up after a moment, since losing an
/// update beats holding up Claude.
pub fn lock(base: &Path) -> Option<fs::File> {
    let f = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(base.join("lock"))
        .inspect_err(|e| debug!("can't open the lock on {base:?}: {e}"))
        .ok()?;
    let deadline = Instant::now() + Duration::from_millis(300);
    while let Err(e) = f.try_lock() {
        if Instant::now() >= deadline {
            debug!("going on without the lock on {base:?}: {e}");
            return None;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    Some(f)
}

/// Record a hook event. `on` is whether sessions should be tracked at all.
/// Failures are only logged: tracking must never get in Claude's way. Returns
/// whether this is a Notification that we already alerted for.
pub fn record(input: &HookInput, on: bool) -> bool {
    let Some(base) = base_dir() else {
        return false;
    };
    let Some(path) = input
        .session_id
        .as_deref()
        .and_then(|id| session_file(&base, id))
    else {
        return false;
    };
    let event = input.hook_event_name.as_deref().unwrap_or("Notification");
    // While we're off, events go by unseen, so what we knew becomes wrong.
    if !on || event == "SessionEnd" {
        let _ = fs::remove_file(&path);
        return false;
    }
    // Only an event that is sent when tracking is set up may start a session's
    // file. Notification predates tracking: without the other hooks (an update
    // doesn't add them) nothing would ever take the session off the list.
    let starts = matches!(event, "UserPromptSubmit" | "PermissionRequest" | "Stop");
    // Most tool calls end here: no request was open, so there's nothing to do.
    let known = read_session(&path);
    match &known {
        None if !starts => return false,
        Some(s) if !starts && event != "Notification" && s.requests.is_empty() => return false,
        _ => {}
    }
    if let Err(e) = create_private(&sessions_dir(&base)) {
        debug!("sessions aren't tracked: can't make their folder: {e}");
        return false;
    }
    let _lock = lock(&base);
    let before = read_session(&path);
    let mut s = before.clone().unwrap_or_default();
    let pid = process_tree::claude_pid();
    let pid_start = pid.and_then(process_tree::start_ticks);
    if (s.pid, s.pid_start) != (pid, pid_start) {
        // Resumed in another process: the old one's dialogs are gone.
        s = Session {
            pid,
            pid_start,
            ..Session::default()
        };
    }
    s.id = input.session_id.clone().unwrap_or_default();
    s.cwd = input.cwd.clone().or(s.cwd);
    s.tmux = TmuxPane::from_env();
    let already_alerted = event == "Notification"
        && input.notification_type == Some(NotificationType::PermissionPrompt)
        && {
            let as_is = s.clone();
            take_alerted(&mut s, |r| is_running(&as_is, r))
        };
    apply(&mut s, input, Now::read());
    if before.as_ref() != Some(&s) {
        let _ = write_session(&base, &path, &s);
    }
    already_alerted
}

/// Change the file of session `id`, if there is one, and return what `f` did.
fn change<T>(id: &str, f: impl FnOnce(&mut Session) -> T) -> Option<T> {
    let base = base_dir()?;
    let path = session_file(&base, id)?;
    let _lock = lock(&base);
    let Some(before) = read_session(&path) else {
        debug!("session {id:?} isn't tracked");
        return None;
    };
    let mut s = before.clone();
    let result = f(&mut s);
    if s != before {
        write_session(&base, &path, &s).ok()?;
    }
    Some(result)
}

/// Where a request that we should alert for came from.
pub struct Asker {
    pub cwd: Option<String>,
    /// Its Claude process.
    pub pid: Option<u32>,
}

/// List the requests of session `id` that have been open for `delay`. `Some`
/// when that calls for an alert, which is then the caller's to send. The debug log
/// has the reason when it doesn't.
pub fn claim_alert(id: &str, delay: Duration) -> Option<Asker> {
    change(id, |s| {
        if !s.alive() {
            debug!("no alert: the session's Claude has ended");
            return None;
        }
        let as_is = s.clone();
        let running = |r: &Request| is_running(&as_is, r);
        if !claim(s, delay.as_secs_f64(), Now::read(), running) {
            debug!("no alert: the prompt is closed, already listed, or behind an older one");
            return None;
        }
        Some(Asker {
            cwd: s.cwd.clone(),
            pid: s.pid,
        })
    })?
}

/// The alert from `claim_alert` wasn't sent, because the user is looking at the
/// session. They may look away without answering, so let its Notification decide.
pub fn unclaim_alert(id: &str) {
    change(id, |s| {
        s.requests.iter_mut().for_each(|r| r.alerted = false)
    });
}

/// Every tracked session whose Claude is still running. Removes the files of
/// the others: a killed Claude sends no SessionEnd.
fn load_all() -> Vec<Session> {
    let Some(base) = base_dir() else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(sessions_dir(&base)) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|e| {
            let s = read_session(&e.path())?;
            let alive = s.alive();
            if !alive {
                let _ = fs::remove_file(e.path());
            }
            alive.then_some(s)
        })
        .collect()
}

// ---- `list` and `focus` -----------------------------------------------------

#[derive(Debug, PartialEq, Eq, Serialize)]
struct Row {
    id: String,
    project: String,
    reason: Reason,
    label: &'static str,
    detail: Option<String>,
    since: u64,
}

/// The waiting sessions, in menu order: what blocks Claude first, then the
/// finished ones, longest wait first in each group.
fn rows(sessions: &[Session], details: bool) -> Vec<Row> {
    let mut rows: Vec<Row> = sessions
        .iter()
        .filter_map(|s| {
            let w = waiting(s, |r| is_running(s, r))?;
            Some(Row {
                id: s.id.clone(),
                project: s
                    .cwd
                    .as_deref()
                    .and_then(project_name)
                    .unwrap_or_else(|| "Claude Code".into()),
                reason: w.reason,
                label: w.reason.label(),
                detail: w.detail.filter(|_| details).map(String::from),
                since: w.since,
            })
        })
        .collect();
    rows.sort_by(|a, b| {
        (a.reason == Reason::Finished, a.since, &a.id).cmp(&(
            b.reason == Reason::Finished,
            b.since,
            &b.id,
        ))
    });
    rows
}

pub fn list(json: bool) {
    let config = Config::load();
    let sessions = load_all();
    let rows = rows(&sessions, config.waiting_details);
    let hooks_ok = ClaudeSettings::load()
        .is_ok_and(|s| s.is_some_and(|s| s.missing_tracking_hooks().is_empty()));
    if json {
        // The extension watches this directory, so it has to exist.
        let dir = base_dir().map(|b| sessions_dir(&b));
        if let Some(d) = &dir {
            let _ = create_private(d);
        }
        let prompts: serde_json::Map<String, Value> = sessions
            .iter()
            .filter_map(|s| Some((s.id.clone(), s.prompted_at?.into())))
            .collect();
        let v = serde_json::json!({
            "api": API_VERSION,
            "dir": dir,
            "hooks_ok": hooks_ok,
            "sessions": rows,
            "prompts": prompts,
        });
        outln!("{v}");
        return;
    }
    if rows.is_empty() {
        outln!("Nothing is waiting for you.");
    }
    let now = Now::read().unix();
    for r in &rows {
        let id: String = r.id.chars().take(8).collect();
        let waited = ago(now.saturating_sub(r.since));
        outln!("{id}  {}  {} ({waited})", r.project, r.label);
        if let Some(d) = &r.detail {
            outln!("          {d}");
        }
    }
    if !hooks_ok {
        outln!("note: some hooks aren't set up, so sessions may be missing (see `claude-focus doctor`)");
    }
    if !config.enabled || !config.waiting_list {
        outln!("note: sessions aren't tracked while claude-focus or waiting_list is off");
    }
}

fn ago(secs: u64) -> String {
    match secs {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min", secs / 60),
        3600..=86_399 => format!("{} h", secs / 3600),
        _ => format!("{} d", secs / 86_400),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct FocusCmd {
    session: String,
    /// Print what to raise instead of raising it. The extension uses this: it
    /// raises the window itself, and may know better which one it is.
    target_only: bool,
}

pub fn parse_focus(args: &[String]) -> Result<FocusCmd> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let (session, target_only) = match words.as_slice() {
        [s] => (*s, false),
        [s, "--target"] => (*s, true),
        _ => ("", false),
    };
    ensure!(
        !session.is_empty() && !session.starts_with('-'),
        "usage: claude-focus focus <session>  (ids: `claude-focus list`)"
    );
    Ok(FocusCmd {
        session: session.into(),
        target_only,
    })
}

/// Go to a session: show its tmux pane, then raise its terminal window.
pub fn focus(cmd: &FocusCmd) -> Result<()> {
    use crate::focus::{detect_focuser, session_marker, FocusOutcome, FocusTarget};
    let sessions = load_all();
    let s = find(&sessions, &cmd.session)?;
    let config = Config::load();
    let extra = &config.extra_terminals;
    let pid = match &s.tmux {
        Some(pane) => pane.show(extra)?,
        None => s
            .pid
            .and_then(|pid| process_tree::terminal_pid_from(pid, extra)),
    };
    let target = FocusTarget {
        pid,
        session_marker: session_marker(&s.id),
        flash: config.flash(),
    };
    if cmd.target_only {
        let v = serde_json::json!({
            "pid": target.pid.unwrap_or(0),
            "marker": target.session_marker.unwrap_or_default(),
            "duration_ms": target.flash.duration_ms,
            "border_width": target.flash.width,
            "border_color": target.flash.color.0,
        });
        outln!("{v}");
        return Ok(());
    }
    let problem = match detect_focuser().focus(&target) {
        FocusOutcome::Raised | FocusOutcome::AlreadyFocused => return Ok(()),
        FocusOutcome::NotFound => "couldn't find that session's terminal window".into(),
        FocusOutcome::Unavailable(name) => {
            format!("{name} didn't answer (see `claude-focus doctor`)")
        }
        FocusOutcome::NotAsked(missing) => format!("can't raise the window: {missing}"),
    };
    // Still an error with the pane showing: its window may be out of sight.
    match s.tmux {
        Some(_) => bail!("switched to its tmux pane, but {problem}"),
        None => bail!("{problem}"),
    }
}

/// The session whose id is or starts with `id`.
fn find<'a>(sessions: &'a [Session], id: &str) -> Result<&'a Session> {
    if let Some(s) = sessions.iter().find(|s| s.id == id) {
        return Ok(s);
    }
    let mut matches = sessions.iter().filter(|s| s.id.starts_with(id));
    match (matches.next(), matches.next()) {
        (Some(s), None) => Ok(s),
        (None, _) => bail!("no session {id:?} (see `claude-focus list`)"),
        _ => bail!("more than one session starts with {id:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now(secs: u64) -> Now {
        Now {
            unix_ms: secs * 1000,
            uptime: secs as f64,
        }
    }

    /// Run events (as Claude Code sends them) through `apply`, one per second.
    fn replay(events: &[Value]) -> Session {
        let mut s = Session::default();
        for (i, e) in events.iter().enumerate() {
            let input: HookInput = serde_json::from_value(e.clone()).unwrap();
            apply(&mut s, &input, now(100 + i as u64));
        }
        s
    }

    fn shown(s: &Session) -> Option<(Reason, Option<&str>)> {
        waiting(s, |_| false).map(|w| (w.reason, w.detail))
    }

    fn prompt(text: &str) -> Value {
        serde_json::json!({"hook_event_name": "UserPromptSubmit", "prompt": text})
    }
    fn bash(event: &str, command: &str) -> Value {
        serde_json::json!({"hook_event_name": event, "tool_name": "Bash",
            "tool_input": {"command": command, "description": "x"}})
    }
    fn by_agent(mut e: Value, agent: &str) -> Value {
        e["agent_id"] = agent.into();
        e
    }
    fn notification(kind: &str) -> Value {
        serde_json::json!({"hook_event_name": "Notification", "notification_type": kind,
            "message": "Claude needs your permission"})
    }
    fn event(name: &str) -> Value {
        serde_json::json!({"hook_event_name": name})
    }

    const NEEDS_LS: Option<(Reason, Option<&str>)> = Some((Reason::Permission, Some("ls")));

    #[test]
    fn the_extension_is_made_for_this_api() {
        let cli = include_str!("../extension/cli.js");
        let check = format!("data.api === {API_VERSION} ");
        assert!(cli.contains(&check), "no {check:?}");
    }

    #[test]
    fn a_request_is_listed_from_its_notification_until_the_tool_ran() {
        let mut events = vec![prompt("go"), bash("PermissionRequest", "ls")];
        assert_eq!(shown(&replay(&events)), None); // may be answered right away
        events.push(notification("permission_prompt"));
        assert_eq!(shown(&replay(&events)), NEEDS_LS);
        for end in ["PostToolUse", "PostToolUseFailure"] {
            let mut done = events.clone();
            done.push(bash(end, "ls"));
            assert_eq!(shown(&replay(&done)), None, "{end}");
        }
    }

    /// `claim` at `at` seconds, with a delay of one second.
    fn claim_at(s: &mut Session, at: u64) -> bool {
        claim(s, 1.0, now(at), |_| false)
    }

    #[test]
    fn a_request_still_open_after_the_delay_is_listed_and_alerted_once() {
        let mut s = replay(&[prompt("go"), bash("PermissionRequest", "ls")]); // at 101
        assert!(!claim_at(&mut s, 101));
        assert_eq!(shown(&s), None);
        assert!(claim_at(&mut s, 102));
        assert_eq!(shown(&s), NEEDS_LS);
        assert!(!claim_at(&mut s, 103));
        // Its Notification is no news; another one is about something else.
        assert!(take_alerted(&mut s, |_| false));
        assert!(!take_alerted(&mut s, |_| false));
    }

    #[test]
    fn nothing_is_claimed_once_answered_running_or_notified() {
        let asked = [prompt("go"), bash("PermissionRequest", "ls")];
        let mut answered = replay(&[&asked[..], &[bash("PostToolUse", "ls")]].concat());
        assert!(!claim_at(&mut answered, 110));
        let mut notified = replay(&[&asked[..], &[notification("permission_prompt")]].concat());
        assert!(!claim_at(&mut notified, 110));
        let mut running = replay(&asked);
        assert!(!claim(&mut running, 1.0, now(110), |_| true));
        assert_eq!(shown(&running), None);
    }

    #[test]
    fn a_request_behind_an_open_one_is_listed_but_left_to_its_notification() {
        let mut s = replay(&[
            prompt("go"),
            bash("PermissionRequest", "ls"), // at 101
            by_agent(bash("PermissionRequest", "pwd"), "a1"), // at 102
        ]);
        assert!(claim(&mut s, 1.0, now(102), |_| false));
        assert!(!claim_at(&mut s, 103));
        assert!(s.requests.iter().all(|r| r.notified));
        // This may be about either, so it isn't taken for the alerted one.
        assert!(!take_alerted(&mut s, |_| false));
        // Unless the other one runs already.
        assert!(take_alerted(&mut s, |r| r.agent.is_some()));
    }

    #[test]
    fn a_notification_without_an_open_request_is_never_taken_as_alerted() {
        let mut s = replay(&[prompt("go"), bash("PermissionRequest", "ls")]);
        assert!(claim_at(&mut s, 102));
        assert!(!take_alerted(&mut s, |_| true)); // approved, and now running
        assert!(!take_alerted(&mut Session::default(), |_| false));
    }

    #[test]
    fn rejecting_takes_it_off() {
        // "No"/Esc sends Interrupt, "No" with feedback sends PostToolBatch.
        for end in ["Interrupt", "PostToolBatch", "Stop"] {
            let s = replay(&[
                prompt("go"),
                bash("PermissionRequest", "ls"),
                notification("permission_prompt"),
                event(end),
            ]);
            assert_eq!(shown(&s), None, "{end}");
        }
    }

    #[test]
    fn another_tools_end_leaves_the_request_open() {
        let s = replay(&[
            prompt("go"),
            bash("PermissionRequest", "ls"),
            bash("PermissionRequest", "pwd"),
            notification("permission_prompt"),
            bash("PostToolUse", "pwd"),
            serde_json::json!({"hook_event_name": "PostToolUse", "tool_name": "Read",
                "tool_input": {"file_path": "/x"}}),
        ]);
        assert_eq!(shown(&s), NEEDS_LS);
    }

    #[test]
    fn a_question_is_told_apart_and_cleared_by_its_answer() {
        let ask = serde_json::json!({"questions": [{"question": "Which db?"}]});
        let mut events = vec![
            prompt("go"),
            serde_json::json!({"hook_event_name": "PermissionRequest",
                "tool_name": "AskUserQuestion", "tool_input": ask}),
            notification("permission_prompt"),
        ];
        assert_eq!(
            shown(&replay(&events)),
            Some((Reason::Question, Some("Which db?")))
        );
        // The answers are part of the input by now.
        events.push(serde_json::json!({"hook_event_name": "PostToolUse",
            "tool_name": "AskUserQuestion",
            "tool_input": {"questions": [{"question": "Which db?"}], "answers": {"a": "b"}}}));
        assert_eq!(shown(&replay(&events)), None);
    }

    #[test]
    fn a_subagents_request_outlives_the_main_sessions_events() {
        let mut events = vec![
            prompt("go"),
            by_agent(bash("PermissionRequest", "ls"), "a1"),
            event("Stop"),
            notification("permission_prompt"),
            bash("PostToolUse", "ls"),
            event("PostToolBatch"),
            prompt("<task-notification>\n<task-id>other</task-id>"),
            event("Stop"),
        ];
        assert_eq!(shown(&replay(&events)), NEEDS_LS);
        for end in ["PostToolBatch", "SubagentStop"] {
            let mut done = events.clone();
            done.push(by_agent(event(end), "a1"));
            assert_eq!(shown(&replay(&done)), None, "{end}");
        }
        // A prompt the user typed means no dialog is open any more.
        events.push(prompt("next"));
        assert_eq!(shown(&replay(&events)), None);
    }

    #[test]
    fn finished_is_listed_after_the_idle_notification() {
        let stop = serde_json::json!({"hook_event_name": "Stop",
            "last_assistant_message": "## Done\n\nAll **good**."});
        let mut events = vec![prompt("go"), stop];
        assert_eq!(shown(&replay(&events)), None);
        events.push(notification("idle_prompt"));
        let s = replay(&events);
        assert_eq!(shown(&s), Some((Reason::Finished, Some("Done"))));
        assert_eq!(waiting(&s, |_| false).unwrap().since, 101); // since Stop
        events.push(prompt("more"));
        assert_eq!(shown(&replay(&events)), None);
    }

    #[test]
    fn an_mcp_form_is_listed_from_its_notification_alone() {
        let form = serde_json::json!({"notification_type": "elicitation_dialog",
            "message": "Pick a repo"});
        let mut events = vec![prompt("go"), form];
        assert_eq!(
            shown(&replay(&events)),
            Some((Reason::Question, Some("Pick a repo")))
        );
        events.push(notification("elicitation_response"));
        assert_eq!(shown(&replay(&events)), None);
    }

    #[test]
    fn a_running_command_is_not_waiting() {
        let s = replay(&[
            prompt("go"),
            bash("PermissionRequest", "ls"),
            notification("permission_prompt"),
        ]);
        assert_eq!(waiting(&s, |r| r.command.as_deref() == Some("ls")), None);
    }

    #[test]
    fn squash_sees_through_requoting() {
        let command = "echo 'it'\\''s' \"fine\" &&\n sleep 1";
        let wrapped = format!("bash -c eval '{}'", command.replace('\'', r"'\''"));
        assert!(squash(&wrapped).contains(&squash(command)));
    }

    #[test]
    fn details_are_short_single_lines_without_control_characters() {
        let d = |tool, args| describe(tool, &args, Some("/p"));
        let json = |k: &str, v: &str| serde_json::json!({ k: v });
        assert_eq!(
            d("Bash", json("command", "a \\\n  b\u{1b}[31m\u{202e}")).as_deref(),
            Some("a \\ b[31m")
        );
        assert_eq!(
            d("Edit", json("file_path", "/p/src/a.rs")).as_deref(),
            Some("Edit src/a.rs")
        );
        assert_eq!(
            d("Edit", json("file_path", "/project/a.rs")).as_deref(),
            Some("Edit /project/a.rs")
        );
        assert_eq!(
            d("mcp__github__get_me", Value::Null).as_deref(),
            Some("github: get_me")
        );
        let long = d("Bash", json("command", &"é".repeat(300))).unwrap();
        assert_eq!(long.chars().count(), 201);
    }

    #[test]
    fn rows_put_blocking_requests_first_then_the_longest_wait() {
        let session = |id: &str, since: u64, idle: bool| Session {
            id: id.into(),
            cwd: Some(format!("/x/{id}")),
            idle,
            stopped_at: Some(since),
            requests: if idle {
                vec![]
            } else {
                vec![Request {
                    agent: None,
                    tool: None,
                    input: 0,
                    reason: Reason::Permission,
                    detail: Some("d".into()),
                    command: None,
                    since,
                    uptime: 0.0,
                    notified: true,
                    alerted: false,
                }]
            },
            ..Session::default()
        };
        let all = [
            session("idle", 1, true),
            session("new", 9, false),
            session("old", 5, false),
        ];
        let r = rows(&all, true);
        let ids: Vec<&str> = r.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["old", "new", "idle"]);
        assert_eq!(r[0].detail.as_deref(), Some("d"));
        assert_eq!(rows(&all, false)[0].detail, None);
    }

    #[test]
    fn unsafe_session_ids_get_no_file() {
        let base = Path::new("/run/x");
        assert!(session_file(base, "50613d2b-7490").is_some());
        for bad in ["", "../../etc/passwd", "a/b", ".", "a b"] {
            assert_eq!(session_file(base, bad), None, "{bad}");
        }
    }

    #[test]
    fn find_accepts_a_unique_prefix() {
        let s = |id: &str| Session {
            id: id.into(),
            ..Session::default()
        };
        let all = [s("abc1"), s("abd2"), s("ab")];
        assert_eq!(find(&all, "abc").unwrap().id, "abc1");
        assert_eq!(find(&all, "ab").unwrap().id, "ab"); // exact beats prefix
        assert!(find(&all, "a").is_err());
        assert!(find(&all, "zz").is_err());
    }

    #[test]
    fn parse_focus_wants_one_session() {
        let p = |a: &[&str]| parse_focus(&a.iter().map(ToString::to_string).collect::<Vec<_>>());
        assert_eq!(
            p(&["abc", "--target"]).unwrap(),
            FocusCmd {
                session: "abc".into(),
                target_only: true
            }
        );
        assert!(p(&["abc"]).is_ok());
        assert!(p(&[]).is_err());
        assert!(p(&["--target"]).is_err());
        assert!(p(&["a", "b"]).is_err());
    }

    #[test]
    fn a_tool_call_is_the_same_in_any_key_order() {
        let hash = |tool_input: &str| {
            let json = format!(r#"{{"tool_input": {tool_input}}}"#);
            hash_input(&serde_json::from_str(&json).unwrap())
        };
        let call = hash(r#"{"a": 1, "b": {"c": 2, "d": 3}}"#);
        assert_eq!(call, hash(r#"{"b": {"d": 3, "c": 2}, "a": 1}"#));
        assert_ne!(call, hash(r#"{"a": 1, "b": {"c": 3, "d": 2}}"#));
    }
}
