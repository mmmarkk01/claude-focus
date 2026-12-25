mod claude_settings;
mod config;
mod config_cmd;
mod dbus;
mod dirs;
mod doctor;
mod focus;
mod notification;
mod notify;
mod output;
mod process_tree;
mod quiet_hours;
mod sessions;
mod subprocess;
mod text;
mod update;

use anyhow::{anyhow, Result};
use config::Config;
use notification::NotificationType;
use output::{errln, outln};
use serde::Deserialize;
use std::io::Read;
use std::process::ExitCode;
use std::time::Duration;

/// What Claude Code sends a hook. Which of these are there depends on the event.
#[derive(Debug, Deserialize)]
pub struct HookInput {
    session_id: Option<String>,
    cwd: Option<String>,
    hook_event_name: Option<String>,
    notification_type: Option<NotificationType>,
    message: Option<String>,
    // The rest is for the events that track waiting sessions.
    agent_id: Option<String>,
    tool_name: Option<String>,
    tool_input: Option<serde_json::Value>,
    prompt: Option<String>,
    last_assistant_message: Option<String>,
}

fn main() -> ExitCode {
    let result = args().and_then(|args| parse_args(&args)).and_then(run);
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            errln!("claude-focus: {e:#}");
            ExitCode::FAILURE
        }
    }
}

/// The command line arguments after the program's name.
fn args() -> Result<Vec<String>> {
    std::env::args_os()
        .skip(1)
        .map(|arg| {
            arg.into_string()
                .map_err(|arg| anyhow!("argument {arg:?} isn't valid UTF-8"))
        })
        .collect()
}

/// Only the commands can fail. The hook never does: it must not block Claude
/// Code, so it always exits 0.
fn run(command: Command) -> Result<()> {
    match command {
        Command::Hook => {
            if let Err(e) = run_hook() {
                errln!("claude-focus: {e:#}");
            }
        }
        Command::AlertIfOpen { session, delay } => alert_if_open(&session, delay),
        Command::Config(cmd) => config_cmd::run(cmd)?,
        Command::Enable(on) => config_cmd::set_enabled(on)?,
        Command::Precise(wanted) => claude_settings::precise(wanted)?,
        Command::Update(cmd) => update::run(cmd)?,
        Command::List { json } => sessions::list(json),
        Command::Focus(cmd) => sessions::focus(&cmd)?,
        Command::Version => outln!("claude-focus {}", env!("CARGO_PKG_VERSION")),
        Command::Test(only) => run_test(only),
        Command::Doctor => doctor::run(),
        Command::Help => print_help(),
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Hook,
    /// Internal, so not in the help: see `alert_later`.
    AlertIfOpen {
        session: String,
        delay: Duration,
    },
    Config(config_cmd::ConfigCmd),
    Enable(bool),
    Precise(Option<bool>),
    Update(update::UpdateCmd),
    List {
        json: bool,
    },
    Focus(sessions::FocusCmd),
    Version,
    Test(Option<NotificationType>),
    Doctor,
    Help,
}

/// Parse CLI args (already stripped of argv[0]). No args (or `hook`) preserves
/// the stdin-hook contract Claude Code relies on; anything unknown shows help
/// rather than blocking on stdin.
fn parse_args(args: &[String]) -> Result<Command> {
    let Some((name, rest)) = args.split_first() else {
        return Ok(Command::Hook);
    };
    Ok(match name.as_str() {
        "hook" => Command::Hook,
        "alert-if-open" => match (rest.first(), rest.get(1).and_then(|d| d.parse().ok())) {
            (Some(session), Some(ms)) => Command::AlertIfOpen {
                session: session.clone(),
                delay: Duration::from_millis(ms),
            },
            _ => Command::Help,
        },
        "--version" | "-V" => Command::Version,
        "doctor" => Command::Doctor,
        "config" => Command::Config(config_cmd::parse(rest)?),
        "update" => Command::Update(update::parse(rest)?),
        "list" => Command::List {
            json: rest.first().is_some_and(|a| a == "--json"),
        },
        "focus" => Command::Focus(sessions::parse_focus(rest)?),
        "on" => Command::Enable(true),
        "off" => Command::Enable(false),
        "precise" => Command::Precise(claude_settings::parse_precise(rest)?),
        "test" => Command::Test(rest.first().map(|t| t.as_str().into())),
        _ => Command::Help, // `--help` and `-h` too
    })
}

fn print_help() {
    errln!(
        "claude-focus {}\n\n\
         Usage:\n  \
         claude-focus            Run as a Claude Code Notification hook (reads JSON on stdin)\n  \
         claude-focus test [t]   Fire synthetic notification(s) through the real focus+notify path\n  \
         claude-focus doctor     Check deps, config, desktop, extension, and hook registration\n  \
         claude-focus list       Show the sessions that are waiting for you (`--json` for scripts)\n  \
         claude-focus focus <s>  Go to that session's window (and tmux pane)\n  \
         claude-focus on|off     Turn alerts on or off (the hook stays installed)\n  \
         claude-focus precise    Skip alerts while you're looking at Claude: `precise on` (or `off`)\n  \
         claude-focus update     Install the latest release (`update --check` to just look)\n  \
         claude-focus config     Show settings; `config set <key> <value>` to change one\n  \
         claude-focus --version  Print version\n\n\
         License: {}",
        env!("CARGO_PKG_VERSION"),
        env!("CARGO_PKG_LICENSE")
    );
}

/// Diagnostic: fire synthetic notification(s) through the REAL focus+notify
/// code, intentionally BYPASSING both the notify_types allowlist AND the config
/// `mode` gate (`force = true`) — `test` always exercises focus AND notify so
/// you can confirm each leg. Highlights the invoking terminal (the /proc walk
/// starts from this process, and `CLAUDE_CODE_SESSION_ID`, when set, picks the
/// exact window by its title marker). Without a type (`only`), each one fires.
fn run_test(only: Option<NotificationType>) {
    let config = Config::load();
    let cwd = std::env::current_dir()
        .ok()
        .map(|p| p.to_string_lossy().into_owned());
    if !config.enabled {
        outln!("note: claude-focus is off — real notifications are ignored (`claude-focus on` to enable)");
    }
    // Run from inside Claude Code (`!claude-focus test`), this targets that
    // session's own window by its title marker, like a real notification.
    let session_id = std::env::var("CLAUDE_CODE_SESSION_ID").ok();
    let types = only.map_or_else(|| NotificationType::CONFIGURABLE.to_vec(), |t| vec![t]);
    for (i, notification_type) in types.iter().enumerate() {
        // Space them out, so each one can be seen on its own.
        if i > 0 {
            std::thread::sleep(Duration::from_millis(800));
        }
        let note = if config.alerts_for(notification_type) {
            ""
        } else {
            "  (not in your notify_types — forcing anyway)"
        };
        outln!("→ firing {notification_type}{note}");
        dispatch(
            notification_type,
            "",
            cwd.as_deref(),
            session_id.as_deref(),
            &config,
            true,
            std::process::id(),
        );
    }
}

/// SessionStart hook: tag the terminal title so the extension can later match
/// this exact window. Prints the JSON Claude Code consumes.
fn run_session_start(input: &HookInput) {
    if let Some(json) =
        session_start_terminal_sequence(input.session_id.as_deref(), input.cwd.as_deref())
    {
        output::hook_line(&json);
    }
}

fn run_hook() -> Result<()> {
    let mut json = String::new();
    std::io::stdin().read_to_string(&mut json)?;
    let input: HookInput = serde_json::from_str(&json)?;

    if input.hook_event_name.as_deref() == Some("SessionStart") {
        run_session_start(&input);
        return Ok(());
    }

    let config = Config::load();
    let track = config.enabled && config.waiting_list;
    let already_alerted = sessions::record(&input, track);
    if track && input.hook_event_name.as_deref() == Some("PermissionRequest") {
        if let Some(id) = &input.session_id {
            alert_later(id, config.alert_delay_ms);
        }
    }
    // The other events are only for tracking.
    let is_notification = input
        .hook_event_name
        .as_deref()
        .is_none_or(|e| e == "Notification");
    if !config.enabled || !is_notification || already_alerted {
        return Ok(());
    }

    let notification_type = input.notification_type.unwrap_or_else(|| "".into());
    if config.alerts_for(&notification_type) {
        dispatch(
            &notification_type,
            input.message.as_deref().unwrap_or(""),
            input.cwd.as_deref(),
            input.session_id.as_deref(),
            &config,
            false,
            std::process::id(),
        );
    }
    Ok(())
}

/// Leave a process behind that runs `alert_if_open` after `delay_ms`, so that
/// neither the hook nor Claude waits for it. If it can't be started, Claude
/// Code's Notification still brings the alert, about 6 s after the request.
fn alert_later(session_id: &str, delay_ms: u32) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["alert-if-open", session_id, &delay_ms.to_string()]);
    let _ = subprocess::start_detached(&mut cmd);
}

/// Wait for `delay`, then list the session and alert if what it asked for then
/// is still open.
fn alert_if_open(session_id: &str, delay: Duration) {
    std::thread::sleep(delay);
    // Read it only now: we may have been turned off in the meantime.
    let config = Config::load();
    if !config.enabled || !config.waiting_list {
        return;
    }
    let Some(asker) = sessions::claim_alert(session_id, delay) else {
        return;
    };
    // What Claude Code calls all of them, questions and plans too.
    let notification_type = NotificationType::PermissionPrompt;
    if !config.alerts_for(&notification_type) {
        return;
    }
    let done = dispatch(
        &notification_type,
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

/// The window title set for a Claude session: `claude · <project> [cf:<id8>]`,
/// or `claude [cf:<id8>]` when there is no project dir. The bracketed marker is
/// what the extension matches.
fn session_start_title(cwd: Option<&str>, marker: &str) -> String {
    match cwd.and_then(text::project_name) {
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
    notification_type: &NotificationType,
    message: &str,
    cwd: Option<&str>,
    session_id: Option<&str>,
    config: &Config,
    force: bool,
    pid: u32,
) -> bool {
    let should_focus = force || config.mode.focuses();
    let should_notify = force || config.mode.notifies();

    // Runs alongside the search for the window below, which can take a while.
    // `test` always alerts, so it doesn't ask.
    let dnd = (should_notify && !force).then(notify::DndCheck::start);
    let alert = || {
        if should_notify {
            notify::send_notification(notification_type, message, cwd, config, dnd);
        }
    };
    if !should_focus {
        alert();
        return true;
    }

    let session_marker = session_id.and_then(focus::session_marker);
    // Without the marker in its title the window is only a guess, which must not
    // drop the alert. Extensions before v7 can still answer "already focused" to
    // one (#68).
    let may_drop_alert = should_notify && session_marker.is_some() && focus::precise_matching_on();
    let raise = || {
        focus::detect_focuser().focus(&focus::FocusTarget {
            // Asks tmux, which can be slow to answer.
            pid: process_tree::terminal_pid_from(pid),
            session_marker,
            duration_ms: config.notification_timeout_ms,
        })
    };

    if may_drop_alert {
        // The title can't tell which tmux window is showing, so ask tmux as well.
        let suppress =
            focus::focus_suppresses_notify(&raise(), force) && process_tree::tmux_pane_is_showing();
        if !suppress {
            alert();
        }
        return !suppress;
    }

    // The outcome doesn't matter, so don't let it hold up the alert.
    std::thread::scope(|scope| {
        let raising = std::thread::Builder::new().spawn_scoped(scope, raise);
        alert();
        // The request is made by this process, so it must be out before we exit,
        // and an older extension needs a second one after its answer to the first.
        if let Ok(raising) = raising {
            let _ = raising.join();
        }
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Command> {
        let args: Vec<String> = args.iter().map(ToString::to_string).collect();
        parse_args(&args)
    }

    #[test]
    fn commands_parse() {
        for (args, expected) in [
            (&[][..], Command::Hook),
            (&["hook"], Command::Hook),
            (&["--version"], Command::Version),
            (&["-V"], Command::Version),
            (&["doctor"], Command::Doctor),
            (&["on"], Command::Enable(true)),
            (&["off"], Command::Enable(false)),
            (&["list"], Command::List { json: false }),
            (&["list", "--json"], Command::List { json: true }),
            (
                &["config", "path"],
                Command::Config(config_cmd::ConfigCmd::Path),
            ),
            (&["test"], Command::Test(None)),
            (
                &["test", "idle_prompt"],
                Command::Test(Some(NotificationType::IdlePrompt)),
            ),
            (&["--help"], Command::Help),
            (&["-h"], Command::Help),
            (&["bogus"], Command::Help),
            (
                &["alert-if-open", "abc", "1000"],
                Command::AlertIfOpen {
                    session: "abc".into(),
                    delay: Duration::from_secs(1),
                },
            ),
            (&["alert-if-open", "abc"], Command::Help),
            (&["alert-if-open", "abc", "x"], Command::Help),
        ] {
            assert_eq!(parse(args).unwrap(), expected, "{args:?}");
        }
    }

    #[test]
    fn a_wrong_subcommand_is_an_error() {
        for args in [["config", "bogus"], ["update", "bogus"], ["focus", "-x"]] {
            assert!(parse(&args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn hook_input_may_leave_anything_out() {
        let input: HookInput = serde_json::from_str("{}").unwrap();
        assert_eq!(input.notification_type, None);
        let input: HookInput =
            serde_json::from_str(r#"{"notification_type":"brand_new","new_key":1}"#).unwrap();
        assert_eq!(input.notification_type, Some("brand_new".into()));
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
