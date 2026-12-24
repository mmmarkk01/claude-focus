mod config;
mod config_cmd;
mod dbus;
mod doctor;
mod focus;
mod notify;
mod process_tree;
mod sessions;
mod subprocess;
mod update;

use config::Mode;
use serde::Deserialize;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::time::Duration;

#[derive(Debug, Deserialize)]
#[allow(dead_code)]
pub struct HookInput {
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    hook_event_name: Option<String>,
    #[serde(default)]
    notification_type: Option<String>,
    #[serde(default)]
    message: Option<String>,
    // The rest is for the events that track waiting sessions.
    #[serde(default)]
    agent_id: Option<String>,
    #[serde(default)]
    tool_name: Option<String>,
    #[serde(default)]
    tool_input: Option<serde_json::Value>,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    last_assistant_message: Option<String>,
}

fn main() {
    // Always exit 0 — never block Claude Code.
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match parse_args(&args) {
        // Config commands are driven by the UI, which needs a real exit code to
        // tell success from failure. Only the hook path must always exit 0.
        Command::Config(cmd) => exit_on_err(cmd.and_then(config_cmd::run)),
        Command::Enable(on) => exit_on_err(config_cmd::set_enabled(on)),
        Command::Update(cmd) => exit_on_err(cmd.and_then(update::run)),
        Command::List { json } => exit_on_err(sessions::list(json)),
        Command::Focus(cmd) => exit_on_err(cmd.and_then(sessions::focus)),
        Command::Hook => run(),
        Command::AlertIfOpen { session, delay } => {
            alert_if_open(&session, delay);
            Ok(())
        }
        Command::Version => {
            println!("claude-focus {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Command::Test(t) => run_test(t.as_deref()),
        Command::Doctor => doctor::run(),
        Command::Help => {
            print_help();
            Ok(())
        }
    };
    if let Err(e) = result {
        eprintln!("claude-focus: {e}");
    }
}

fn exit_on_err(r: Result<(), String>) -> ! {
    match r {
        Ok(()) => std::process::exit(0),
        Err(e) => {
            eprintln!("claude-focus: {e}");
            std::process::exit(1);
        }
    }
}

#[derive(Debug)]
enum Command {
    Hook,
    /// Internal, so not in the help: see `alert_later`.
    AlertIfOpen {
        session: String,
        delay: Duration,
    },
    Config(Result<config_cmd::ConfigCmd, String>),
    Enable(bool),
    Update(Result<update::UpdateCmd, String>),
    List {
        json: bool,
    },
    Focus(Result<sessions::FocusCmd, String>),
    Version,
    Test(Option<String>),
    Doctor,
    Help,
}

/// Parse CLI args (already stripped of argv[0]). No args (or `hook`) preserves
/// the stdin-hook contract Claude Code relies on; anything unknown shows help
/// rather than blocking on stdin.
fn parse_args(args: &[String]) -> Command {
    match args.first().map(|s| s.as_str()) {
        None | Some("hook") => Command::Hook,
        Some("alert-if-open") => match (args.get(1), args.get(2).and_then(|d| d.parse().ok())) {
            (Some(session), Some(ms)) => Command::AlertIfOpen {
                session: session.clone(),
                delay: Duration::from_millis(ms),
            },
            _ => Command::Help,
        },
        Some("--version") | Some("-V") => Command::Version,
        Some("doctor") => Command::Doctor,
        Some("config") => Command::Config(config_cmd::parse(&args[1..])),
        Some("update") => Command::Update(update::parse(&args[1..])),
        Some("list") => Command::List {
            json: args.get(1).is_some_and(|a| a == "--json"),
        },
        Some("focus") => Command::Focus(sessions::parse_focus(&args[1..])),
        Some("on") => Command::Enable(true),
        Some("off") => Command::Enable(false),
        Some("test") => Command::Test(args.get(1).cloned()),
        Some("--help") | Some("-h") => Command::Help,
        Some(_) => Command::Help,
    }
}

fn print_help() {
    eprintln!(
        "claude-focus {}\n\n\
         Usage:\n  \
         claude-focus            Run as a Claude Code Notification hook (reads JSON on stdin)\n  \
         claude-focus test [t]   Fire synthetic notification(s) through the real focus+notify path\n  \
         claude-focus doctor     Check deps, config, desktop, extension, and hook registration\n  \
         claude-focus list       Show the sessions that are waiting for you (`--json` for scripts)\n  \
         claude-focus focus <s>  Go to that session's window (and tmux pane)\n  \
         claude-focus on|off     Turn alerts on or off (the hook stays installed)\n  \
         claude-focus update     Install the latest release (`update --check` to just look)\n  \
         claude-focus config     Show settings; `config set <key> <value>` to change one\n  \
         claude-focus --version  Print version",
        env!("CARGO_PKG_VERSION")
    );
}

/// Build the (type, in_allowlist) list `test` will fire. Pure, for testing.
fn test_plan(which: Option<&str>, notify_types: &[String]) -> Vec<(String, bool)> {
    let types: Vec<&str> = match which {
        Some(t) => vec![t],
        None => config::ALL_TYPES.to_vec(),
    };
    types
        .into_iter()
        .map(|t| (t.to_string(), notify_types.iter().any(|x| x == t)))
        .collect()
}

/// Diagnostic: fire synthetic notification(s) through the REAL focus+notify
/// code, intentionally BYPASSING both the notify_types allowlist AND the config
/// `mode` gate (`force = true`) — `test` always exercises focus AND notify so
/// you can confirm each leg. Highlights the invoking terminal (the /proc walk
/// starts from this process, and `CLAUDE_CODE_SESSION_ID`, when set, picks the
/// exact window by its title marker).
fn run_test(which: Option<&str>) -> Result<(), Box<dyn std::error::Error>> {
    let config = config::load_config();
    let cwd = std::env::current_dir()
        .ok()
        .map(|p| p.to_string_lossy().into_owned());
    if !config.enabled {
        println!("note: claude-focus is off — real notifications are ignored (`claude-focus on` to enable)");
    }
    // Run from inside Claude Code (`!claude-focus test`), this targets that
    // session's own window by its title marker, like a real notification.
    let session_id = std::env::var("CLAUDE_CODE_SESSION_ID").ok();
    let plan = test_plan(which, &config.notify_types);
    for (i, (ty, in_allowlist)) in plan.into_iter().enumerate() {
        // Space them out, so each one can be seen on its own.
        if i > 0 {
            std::thread::sleep(Duration::from_millis(800));
        }
        let note = if in_allowlist {
            ""
        } else {
            "  (not in your notify_types — forcing anyway)"
        };
        println!("→ firing {ty}{note}");
        dispatch(
            &ty,
            "",
            cwd.as_deref(),
            session_id.as_deref(),
            &config,
            true,
            std::process::id(),
        );
    }
    Ok(())
}

/// SessionStart hook: tag the terminal title so the extension can later match
/// this exact window. Prints the JSON Claude Code consumes, then exits 0.
fn run_session_start(input: &HookInput) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(json) =
        session_start_terminal_sequence(input.session_id.as_deref(), input.cwd.as_deref())
    {
        println!("{json}");
    }
    Ok(())
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input)?;

    let hook_input: HookInput = serde_json::from_str(&input)?;

    if hook_input.hook_event_name.as_deref() == Some("SessionStart") {
        return run_session_start(&hook_input);
    }

    let config = config::load_config();
    let track = config.enabled && config.waiting_list;
    let already_alerted = sessions::record(&hook_input, track);
    if track && hook_input.hook_event_name.as_deref() == Some("PermissionRequest") {
        if let Some(id) = &hook_input.session_id {
            alert_later(id, config.alert_delay_ms);
        }
    }
    // The other events are only for tracking.
    let is_notification = hook_input
        .hook_event_name
        .as_deref()
        .is_none_or(|e| e == "Notification");
    if !config.enabled || !is_notification || already_alerted {
        return Ok(());
    }

    let notification_type = hook_input.notification_type.as_deref().unwrap_or("");
    let message = hook_input.message.as_deref().unwrap_or("");

    if !should_act(notification_type, &config.notify_types) {
        return Ok(());
    }

    dispatch(
        notification_type,
        message,
        hook_input.cwd.as_deref(),
        hook_input.session_id.as_deref(),
        &config,
        false,
        std::process::id(),
    );

    Ok(())
}

/// Leave a process behind that runs `alert_if_open` after `delay_ms`, so that
/// neither the hook nor Claude waits for it. If it can't be started, Claude
/// Code's Notification still brings the alert, about 6 s after the request.
fn alert_later(session_id: &str, delay_ms: u32) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let _ = std::process::Command::new(exe)
        .args(["alert-if-open", session_id, &delay_ms.to_string()])
        .process_group(0)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

/// Wait for `delay`, then list the session and alert if what it asked for then
/// is still open.
fn alert_if_open(session_id: &str, delay: Duration) {
    std::thread::sleep(delay);
    // Read it only now: we may have been turned off in the meantime.
    let config = config::load_config();
    if !config.enabled || !config.waiting_list {
        return;
    }
    let Some(asker) = sessions::claim_alert(session_id, delay) else {
        return;
    };
    // What Claude Code calls all of them, questions and plans too.
    let notification_type = "permission_prompt";
    if !should_act(notification_type, &config.notify_types) {
        return;
    }
    let done = dispatch(
        notification_type,
        "",
        asker.cwd.as_deref(),
        Some(session_id),
        &config,
        false,
        // The hook that started us is gone, so we're no longer below Claude.
        asker.pid.unwrap_or_else(std::process::id),
    );
    if !done {
        sessions::unclaim_alert(session_id);
    }
}

/// Whether this notification type should trigger action, given the allowlist.
/// An empty/missing type is treated as non-matching: it must be explicitly
/// listed to act (fixes the old empty-type bypass).
fn should_act(notification_type: &str, notify_types: &[String]) -> bool {
    notify_types.iter().any(|t| t == notification_type)
}

/// The window title set for a Claude session: `claude · <project> [cf:<id8>]`,
/// or `claude [cf:<id8>]` when there is no project dir. The bracketed marker is
/// what the extension matches.
fn session_start_title(cwd: Option<&str>, marker: &str) -> String {
    match cwd.and_then(notify::project_basename) {
        Some(project) => format!("claude \u{00b7} {project} {marker}"),
        None => format!("claude {marker}"),
    }
}

/// Build the SessionStart hook's JSON stdout: a top-level `terminalSequence`
/// carrying an OSC 2 (window title) escape, BEL-terminated. `None` when there is
/// no session id to tag (then no title is set and matching uses the PID fallback).
fn session_start_terminal_sequence(session_id: Option<&str>, cwd: Option<&str>) -> Option<String> {
    let marker = session_id.and_then(focus::session_marker)?;
    let title = session_start_title(cwd, &marker);
    let osc = format!("\u{1b}]2;{title}\u{7}");
    Some(serde_json::json!({ "terminalSequence": osc }).to_string())
}

/// Perform the focus and/or notify actions for a notification.
/// Shared by the real hook path (`force = false`, honors `mode`) and the
/// `test` subcommand (`force = true`, fires BOTH legs regardless of `mode`).
/// `pid` is a process in the terminal to focus. Returns false if there was
/// nothing to do, because the user is already looking at the session.
fn dispatch(
    notification_type: &str,
    message: &str,
    cwd: Option<&str>,
    session_id: Option<&str>,
    config: &config::Config,
    force: bool,
    pid: u32,
) -> bool {
    let should_focus = force || config.mode == Mode::Both || config.mode == Mode::FocusOnly;
    let should_notify = force || config.mode == Mode::Both || config.mode == Mode::NotifyOnly;

    // Runs alongside the focus call below, which can take a while. `test` always
    // alerts, so it doesn't ask.
    let dnd = (should_notify && !force).then(notify::DndCheck::start);

    let outcome = if should_focus {
        let target = focus::FocusTarget {
            pid: process_tree::terminal_pid_from(pid),
            session_marker: focus::notification_marker(
                session_id,
                std::env::var("CLAUDE_CODE_DISABLE_TERMINAL_TITLE")
                    .ok()
                    .as_deref(),
            ),
            duration_ms: config.notification_timeout_ms,
        };
        let focuser = focus::detect_focuser();
        if should_notify && target.session_marker.is_some() {
            // Need the result to gate notify (4.3b): synchronous, bounded call.
            focuser.focus(&target)
        } else {
            // Nothing to gate — keep the fast fire-and-forget path. Either
            // focus-only, or no marker: then the window is only a PID guess,
            // which must not drop the alert. Extensions before v7 can still
            // answer "already focused" to one (#68), so don't even ask.
            focuser.focus_detached(&target);
            focus::FocusOutcome::Unavailable
        }
    } else {
        focus::FocusOutcome::Unavailable
    };

    // The title can't tell which tmux window is showing, so ask tmux as well.
    let suppress =
        focus::focus_suppresses_notify(&outcome, force) && process_tree::tmux_pane_is_showing();
    if should_notify && !suppress {
        notify::send_notification(notification_type, message, cwd, config, dnd);
    }
    !suppress
}

#[cfg(test)]
mod tests {
    use super::*;

    fn types() -> Vec<String> {
        vec!["permission_prompt".into(), "idle_prompt".into()]
    }

    #[test]
    fn configured_type_acts() {
        assert!(should_act("idle_prompt", &types()));
    }

    #[test]
    fn unconfigured_type_skips() {
        assert!(!should_act("auth_success", &types()));
    }

    #[test]
    fn empty_type_skips_by_default() {
        // The old code let an empty type bypass the allowlist and always fire.
        assert!(!should_act("", &types()));
    }

    #[test]
    fn empty_type_acts_only_if_explicitly_listed() {
        assert!(should_act("", &[String::new()]));
    }

    #[test]
    fn no_args_is_hook() {
        assert!(matches!(parse_args(&[]), Command::Hook));
    }

    #[test]
    fn alert_if_open_wants_a_session_and_a_delay() {
        let p = |a: &[&str]| parse_args(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert!(matches!(
            p(&["alert-if-open", "abc", "1000"]),
            Command::AlertIfOpen { session, delay }
                if session == "abc" && delay == Duration::from_secs(1)
        ));
        assert!(matches!(p(&["alert-if-open", "abc"]), Command::Help));
        assert!(matches!(p(&["alert-if-open", "abc", "x"]), Command::Help));
    }

    #[test]
    fn version_flag_parses() {
        assert!(matches!(
            parse_args(&["--version".to_string()]),
            Command::Version
        ));
        assert!(matches!(parse_args(&["-V".to_string()]), Command::Version));
    }

    #[test]
    fn doctor_parses() {
        assert!(matches!(
            parse_args(&["doctor".to_string()]),
            Command::Doctor
        ));
    }

    #[test]
    fn on_off_parse() {
        assert!(matches!(
            parse_args(&["on".to_string()]),
            Command::Enable(true)
        ));
        assert!(matches!(
            parse_args(&["off".to_string()]),
            Command::Enable(false)
        ));
    }

    #[test]
    fn config_parses() {
        assert!(matches!(
            parse_args(&["config".to_string(), "path".to_string()]),
            Command::Config(Ok(config_cmd::ConfigCmd::Path))
        ));
        assert!(matches!(
            parse_args(&["config".to_string(), "bogus".to_string()]),
            Command::Config(Err(_))
        ));
    }

    #[test]
    fn test_with_type_parses() {
        match parse_args(&["test".to_string(), "idle_prompt".to_string()]) {
            Command::Test(Some(t)) => assert_eq!(t, "idle_prompt"),
            other => panic!("expected Test(Some), got {other:?}"),
        }
    }

    #[test]
    fn test_without_type_parses() {
        assert!(matches!(
            parse_args(&["test".to_string()]),
            Command::Test(None)
        ));
    }

    #[test]
    fn test_plan_no_arg_covers_all_four_with_allowlist_flags() {
        let notify = vec!["permission_prompt".to_string(), "idle_prompt".to_string()];
        let plan = test_plan(None, &notify);
        assert_eq!(plan.len(), 4);
        // auth_success is absent from the allowlist -> flagged false (forced anyway).
        let auth = plan.iter().find(|(t, _)| t == "auth_success").unwrap();
        assert!(!auth.1);
        let perm = plan.iter().find(|(t, _)| t == "permission_prompt").unwrap();
        assert!(perm.1);
    }

    #[test]
    fn test_plan_single_type() {
        let plan = test_plan(Some("idle_prompt"), &[]);
        assert_eq!(plan, vec![("idle_prompt".to_string(), false)]);
    }

    #[test]
    fn session_start_title_includes_project_and_marker() {
        assert_eq!(
            session_start_title(Some("/home/u/git_repos/claude-focus"), "[cf:50613d2b]"),
            "claude · claude-focus [cf:50613d2b]"
        );
    }

    #[test]
    fn session_start_title_without_project() {
        assert_eq!(session_start_title(None, "[cf:abc]"), "claude [cf:abc]");
        assert_eq!(
            session_start_title(Some("/"), "[cf:abc]"),
            "claude [cf:abc]"
        );
    }

    #[test]
    fn session_start_sequence_is_osc2_json_with_marker() {
        let json = session_start_terminal_sequence(
            Some("50613d2b-7490-497a-965c-6992e1bc7d45"),
            Some("/home/u/git_repos/claude-focus"),
        )
        .expect("a session id yields a sequence");
        // Parse it back and check the exact OSC 2 string.
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(
            v["terminalSequence"].as_str().unwrap(),
            "\u{1b}]2;claude · claude-focus [cf:50613d2b]\u{7}"
        );
    }

    #[test]
    fn session_start_sequence_none_without_session_id() {
        assert_eq!(session_start_terminal_sequence(None, Some("/tmp")), None);
        assert_eq!(
            session_start_terminal_sequence(Some(""), Some("/tmp")),
            None
        );
    }
}
