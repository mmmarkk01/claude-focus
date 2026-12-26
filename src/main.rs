mod border;
mod claude_code;
mod claude_settings;
mod config;
mod config_cmd;
mod dbus;
mod debug_log;
mod dirs;
mod doctor;
mod extension;
mod files;
mod focus;
mod gnome_x11;
mod hooks_cmd;
mod installed;
mod kwin;
mod notification;
mod notify;
mod output;
mod process_tree;
mod quiet_hours;
mod sessions;
mod setup;
mod subprocess;
mod sway;
mod text;
mod throttle;
mod time_limit;
mod title;
mod update;
mod wayland;
mod windows;
mod x11;

use anyhow::{anyhow, Result};
use config::Config;
use debug_log::debug;
use notification::NotificationType;
use output::{errln, outln};
use serde::Deserialize;
use std::io::{IsTerminal, Read};
use std::panic::{self, UnwindSafe};
use std::process::ExitCode;
use std::time::Duration;

/// What Claude Code sends a hook. Which of these are there depends on the event.
#[derive(Debug, Deserialize)]
pub struct HookInput {
    session_id: Option<String>,
    cwd: Option<String>,
    transcript_path: Option<String>,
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

/// How long Claude Code can have to wait for the hook. What we ask others has
/// limits of its own, and an alert is out by then even if none of them answers.
/// This is for what can't have one, like a file on a server that is gone.
const HOOK_LIMIT: Duration = Duration::from_secs(4);
// Or Claude Code would stop the hook before we do.
const _: () = assert!(HOOK_LIMIT.as_secs() < hooks_cmd::TRACKING_TIMEOUT_SECS);

fn main() -> ExitCode {
    log_panics();
    let result = args().and_then(|args| parse_args(&args)).and_then(run);
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            errln!("claude-focus: {e:#}");
            ExitCode::FAILURE
        }
    }
}

/// Have the debug log tell about panics too. Nobody sees what the hook and the
/// processes it leaves behind print.
fn log_panics() {
    let print = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        print(info);
        // Not the message, which can quote what Claude says.
        if let Some(place) = info.location() {
            time_limit::try_to_log(format!("panicked at {place}"));
        }
    }));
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
    use config_cmd::ConfigCmd::Get;
    // The hook logs its event. The other two are what the GNOME extension asks all
    // the time: every 5 seconds while a session waits.
    if !matches!(
        command,
        Command::Hook | Command::List { .. } | Command::Config(Get { .. })
    ) {
        debug!("claude-focus {}: {command:?}", env!("CARGO_PKG_VERSION"));
    }
    match command {
        // Someone wants to know what this is: Claude Code gives it a pipe.
        Command::Hook if std::io::stdin().is_terminal() => print_help(),
        Command::Hook => {
            time_limit::exit_after(HOOK_LIMIT);
            never_fail(run_hook);
        }
        Command::AlertIfOpen { session, delay } => alert_if_open(&session, delay),
        Command::AlertOnceMarked { pid } => alert_once_marked(pid)?,
        Command::Border { window, flash } => border::show(&window, flash)?,
        Command::PlaySound(file) => notify::preview_sound(&file)?,
        Command::Config(cmd) => config_cmd::run(cmd)?,
        Command::Enable(on) => config_cmd::set_enabled(on)?,
        Command::Hooks(cmd) => hooks_cmd::run(&cmd)?,
        Command::EnableExtension => extension::enable(),
        Command::Setup(cmd) => setup::run(&cmd)?,
        Command::Update(cmd) => update::run(cmd)?,
        Command::List { json } => sessions::list(json),
        Command::Focus(cmd) => sessions::focus(&cmd)?,
        Command::Version => outln!("claude-focus {}", env!("CARGO_PKG_VERSION")),
        Command::Test(only) => run_test(only),
        Command::Doctor { json } => doctor::run(json)?,
        Command::Help => print_help(),
    }
    Ok(())
}

/// Run `hook`, and only tell about an error or a panic. That isn't up to a panic
/// hook, which would also end the program for a panic in one of our threads: the
/// alert must still come then.
fn never_fail(hook: impl FnOnce() -> Result<()> + UnwindSafe) {
    if let Ok(Err(e)) = panic::catch_unwind(hook) {
        errln!("claude-focus: {e:#}");
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Hook,
    /// Internal, so not in the help: see `alert_later`.
    AlertIfOpen {
        session: String,
        delay: Duration,
    },
    /// Internal too: see `alert_from_hook`.
    AlertOnceMarked {
        pid: Option<u32>,
    },
    /// Internal too: see `border::start`.
    Border {
        window: String,
        flash: border::Flash,
    },
    /// Internal too: see `notify::preview_sound`.
    PlaySound(String),
    Config(config_cmd::ConfigCmd),
    Enable(bool),
    /// For install.sh and uninstall.sh, so not in the help either.
    Hooks(hooks_cmd::HooksCmd),
    /// For install.sh.
    EnableExtension,
    Setup(setup::SetupCmd),
    Update(update::UpdateCmd),
    List {
        json: bool,
    },
    Focus(sessions::FocusCmd),
    Version,
    Test(Option<NotificationType>),
    Doctor {
        json: bool,
    },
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
        "border" => match border::parse_args(rest) {
            Some((window, flash)) => Command::Border { window, flash },
            None => Command::Help,
        },
        "play-sound" => match rest {
            [file] => Command::PlaySound(file.clone()),
            _ => Command::Help,
        },
        "alert-once-marked" => match rest.first().map(|pid| pid.parse()).transpose() {
            Ok(pid) => Command::AlertOnceMarked { pid },
            Err(_) => Command::Help,
        },
        "--version" | "-V" => Command::Version,
        "doctor" => Command::Doctor {
            json: rest.first().is_some_and(|a| a == "--json"),
        },
        "config" => Command::Config(config_cmd::parse(rest)?),
        "hooks" => Command::Hooks(hooks_cmd::parse(rest)?),
        "enable-extension" => Command::EnableExtension,
        "setup" => Command::Setup(setup::parse(rest)?),
        "update" => Command::Update(update::parse(rest)?),
        "list" => Command::List {
            json: rest.first().is_some_and(|a| a == "--json"),
        },
        "focus" => Command::Focus(sessions::parse_focus(rest)?),
        "on" => Command::Enable(true),
        "off" => Command::Enable(false),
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
         claude-focus doctor     Check deps, config, desktop, extension, and hook registration (`--json` for scripts)\n  \
         claude-focus list       Show the sessions that are waiting for you (`--json` for scripts)\n  \
         claude-focus focus <s>  Go to that session's window (and tmux pane)\n  \
         claude-focus on|off     Turn alerts on or off (the hook stays installed)\n  \
         claude-focus update     Install the latest release (`update --check` to just look)\n  \
         claude-focus setup      Add the hooks, config and extension for you (`--remove` to undo that)\n  \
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

/// The JSON that Claude Code sends on stdin, also as it is.
fn read_hook_input() -> Result<(HookInput, String)> {
    let mut json = String::new();
    std::io::stdin().read_to_string(&mut json)?;
    Ok((serde_json::from_str(&json)?, json))
}

fn run_hook() -> Result<()> {
    let (input, json) = read_hook_input()?;
    let event = input.hook_event_name.as_deref().unwrap_or("Notification");
    debug!(
        "claude-focus {}: hook event {event:?}, notification type {:?}, session {:?}",
        env!("CARGO_PKG_VERSION"),
        input.notification_type.as_ref().map(NotificationType::name),
        input.session_id
    );

    if event == "SessionStart" {
        if let Some(title) = title::at_start(&input) {
            output::hook_line(&title::hook_output(&title));
        }
        return Ok(());
    }

    let config = Config::load();
    let track = config.enabled && config.waiting_list;
    let already_alerted = sessions::record(&input, track);
    if track && event == "PermissionRequest" {
        if let Some(id) = &input.session_id {
            alert_later(id, &config);
        }
        if let Some(title) = title::while_waiting(&input) {
            std::thread::sleep(title::AFTER_CLAUDE);
            output::hook_line(&title::hook_output(&title));
        }
    }
    // The other events are only for tracking.
    if event == "Notification" {
        if !config.enabled {
            debug!("no alert: claude-focus is off");
        } else if already_alerted {
            debug!("no alert: the prompt was dealt with when it opened");
        } else {
            alert_from_hook(&input, &json, &config);
        }
    }
    Ok(())
}

/// Alert for a Notification, if its type is wanted.
fn alert_from_hook(input: &HookInput, json: &str, config: &Config) {
    if !wants_alert(&notification_type(input), config) {
        return;
    }
    // Whether the user is looking at the session shows in the window's title,
    // but that is set only once this hook has exited.
    if config.mode.focuses() {
        if let Some(title) = title::while_waiting(input) {
            if start_alert_once_marked(json).is_ok() {
                output::hook_line(&title::hook_output(&title));
                return;
            }
        }
    }
    alert_for(input, config, std::process::id());
}

/// Whether alerts for this type are wanted.
fn wants_alert(notification_type: &NotificationType, config: &Config) -> bool {
    let wanted = config.alerts_for(notification_type);
    if !wanted {
        debug!(
            "no alert: {:?} isn't in notify_types",
            notification_type.name()
        );
    }
    wanted
}

/// Leave a process behind that runs `alert_once_marked` for the hook input `json`.
fn start_alert_once_marked(json: &str) -> std::io::Result<()> {
    let mut args = vec!["alert-once-marked".to_string()];
    // It is no longer below Claude when it looks for the terminal.
    args.extend(process_tree::claude_pid().map(|pid| pid.to_string()));
    subprocess::start_ourselves(&args, json)
}

/// Alert for the hook input on stdin, once the hook's title is on the window.
fn alert_once_marked(claude: Option<u32>) -> Result<()> {
    let (input, _) = read_hook_input()?;
    std::thread::sleep(title::VISIBLE_AFTER);
    // Read it only now: we may have been turned off in the meantime.
    let config = Config::load();
    if config.enabled {
        alert_for(&input, &config, claude.unwrap_or_else(std::process::id));
    } else {
        debug!("no alert: claude-focus is off");
    }
    Ok(())
}

fn notification_type(input: &HookInput) -> NotificationType {
    let given = input.notification_type.clone();
    given.unwrap_or_else(|| "".into())
}

fn alert_for(input: &HookInput, config: &Config, pid: u32) {
    dispatch(
        &notification_type(input),
        input.message.as_deref().unwrap_or(""),
        input.cwd.as_deref(),
        input.session_id.as_deref(),
        config,
        false,
        pid,
    );
}

/// Leave a process behind that runs `alert_if_open` after `alert_delay_ms`, so
/// that neither the hook nor Claude waits for it. If it can't be started, Claude
/// Code's Notification still brings the alert, about 6 s after the request.
fn alert_later(session_id: &str, config: &Config) {
    let mut delay = Duration::from_millis(config.alert_delay_ms.into());
    if config.mode.focuses() {
        delay = delay.max(title::VISIBLE_AFTER);
    }
    let args = [
        "alert-if-open".to_string(),
        session_id.to_string(),
        delay.as_millis().to_string(),
    ];
    let _ = subprocess::start_ourselves(&args, "");
}

/// Wait for `delay`, then list the session and alert if what it asked for then
/// is still open.
fn alert_if_open(session_id: &str, delay: Duration) {
    std::thread::sleep(delay);
    // Read it only now: we may have been turned off in the meantime.
    let config = Config::load();
    if !config.enabled || !config.waiting_list {
        debug!("no alert: claude-focus or its waiting_list is off");
        return;
    }
    let Some(asker) = sessions::claim_alert(session_id, delay) else {
        return;
    };
    // What Claude Code calls all of them, questions and plans too.
    let notification_type = NotificationType::PermissionPrompt;
    if !wants_alert(&notification_type, &config) {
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
    debug!(
        "alert for {:?} with {config:?}, on desktop {:?}, session type {:?}",
        notification_type.name(),
        focus::current_desktop(),
        std::env::var_os("XDG_SESSION_TYPE")
    );

    // Right after another alert a banner will do. With focus-only there is none.
    let interval = Duration::from_millis(config.alert_interval_ms.into());
    let banner_only = should_notify && !force && !throttle::claim(notification_type, interval);
    if banner_only {
        debug!("the last alert of this type was less than {interval:?} ago: only a banner");
    }

    // Runs alongside the search for the window below, which can take a while.
    // `test` always alerts, so it doesn't ask.
    let dnd = (should_notify && !force).then(|| {
        if config.ignores_dnd(notification_type) {
            notify::DndCheck::skipped()
        } else {
            notify::DndCheck::start()
        }
    });
    // Returns whether there is a banner now.
    let alert = || {
        should_notify
            && notify::send_notification(notification_type, message, cwd, config, dnd, !banner_only)
    };
    if !should_focus {
        alert();
        return true;
    }

    let session_marker = session_id.and_then(focus::session_marker);
    // Without a marker to look for, the window is only a guess, which must not
    // drop the alert. Extensions before v7 can still answer "already focused" to
    // one (#68).
    let may_drop_alert = should_notify && session_marker.is_some();
    let target = || focus::FocusTarget {
        // Asks tmux, which can be slow to answer.
        pid: process_tree::terminal_pid_from(pid, &config.extra_terminals),
        session_marker: session_marker.clone(),
        flash: config.flash(),
    };
    let raise = || {
        let target = target();
        let outcome = focus::detect_focuser().focus(&target);
        debug!("looked for the window of {target:?}: {outcome:?}");
        outcome
    };

    if may_drop_alert {
        let focused = if banner_only {
            let focused = focus::detect_focuser().is_focused(&target());
            debug!("asked whether the session's window is focused: {focused}");
            focused
        } else {
            focus::focus_suppresses_notify(&raise(), force)
        };
        // The title can't tell which tmux window is showing, so ask tmux as well.
        if focused && process_tree::tmux_pane_is_showing() {
            debug!("no alert: the user is looking at the session");
            if !banner_only {
                throttle::unclaim(notification_type);
            }
            return false;
        }
        if !banner_only {
            alert();
            return true;
        }
    }
    if banner_only {
        // Do Not Disturb and quiet hours leave the window as the only sign.
        if !alert() {
            raise();
        }
        return true;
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
            (&["doctor"], Command::Doctor { json: false }),
            (&["doctor", "--json"], Command::Doctor { json: true }),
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
            (
                &["alert-once-marked", "42"],
                Command::AlertOnceMarked { pid: Some(42) },
            ),
            (
                &["alert-once-marked"],
                Command::AlertOnceMarked { pid: None },
            ),
            (&["alert-once-marked", "x"], Command::Help),
            (&["play-sound", "/a b"], Command::PlaySound("/a b".into())),
            (&["play-sound"], Command::Help),
            (
                &["border", "42", "3000", "5", "#ff8800"],
                Command::Border {
                    window: "42".into(),
                    flash: border::Flash {
                        duration_ms: 3000,
                        width: 5,
                        color: border::Color(0xff_88_00),
                    },
                },
            ),
            (&["border", "42", "3000"], Command::Help),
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
    fn the_hook_survives_errors_and_panics() {
        never_fail(|| Ok(()));
        never_fail(|| Err(anyhow!("on purpose")));
        never_fail(|| panic!("on purpose"));
    }

    #[test]
    fn hook_input_may_leave_anything_out() {
        let input: HookInput = serde_json::from_str("{}").unwrap();
        assert_eq!(input.notification_type, None);
        let input: HookInput =
            serde_json::from_str(r#"{"notification_type":"brand_new","new_key":1}"#).unwrap();
        assert_eq!(input.notification_type, Some("brand_new".into()));
    }
}
