//! `claude-focus hooks …`: puts our hooks in Claude Code's settings.json and
//! takes them out again, for scripts/install.sh and scripts/uninstall.sh.
//! `claude-focus setup` does it for the user's own settings.

use crate::claude_code;
use crate::config::read_text;
use crate::files::{resolve_symlinks, write_atomic};
use crate::output::outln;
use crate::sessions::TRACKING_EVENTS;
use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

/// Both scripts look for this text, to tell a binary that has these commands
/// from an older one. That shows its help instead, and exits 0.
const USAGE: &str = "usage:\n  \
    claude-focus hooks install <settings.json> <binary>\n  \
    claude-focus hooks uninstall <settings.json> <binary>";

/// The tracking hooks take milliseconds. This is so that they can never hold up
/// Claude.
pub const TRACKING_TIMEOUT_SECS: u64 = 5;

#[derive(Debug, PartialEq, Eq)]
pub struct HooksCmd {
    action: Action,
    settings: PathBuf,
    /// The path of the installed binary: what the hooks run.
    command: String,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Action {
    Install,
    Uninstall,
}

impl HooksCmd {
    pub fn install(settings: PathBuf, command: String) -> Self {
        Self {
            action: Action::Install,
            settings,
            command,
        }
    }

    pub fn uninstall(settings: PathBuf, command: String) -> Self {
        Self {
            action: Action::Uninstall,
            settings,
            command,
        }
    }
}

/// Parse the words after `hooks`. Err carries a usage message.
pub fn parse(args: &[String]) -> Result<HooksCmd> {
    let rest: Vec<&str> = args.iter().map(String::as_str).collect();
    match rest.as_slice() {
        ["install", settings, command] => {
            Ok(HooksCmd::install(settings.into(), command.to_string()))
        }
        ["uninstall", settings, command] => {
            Ok(HooksCmd::uninstall(settings.into(), command.to_string()))
        }
        _ => bail!(USAGE),
    }
}

pub fn run(cmd: &HooksCmd) -> Result<()> {
    let path = &cmd.settings;
    // A symlink (dotfile managers) stays one.
    let target = resolve_symlinks(path)?;
    let text = read_text(&target)?;
    // Only newer versions of Claude Code know the hooks for the list of waiting
    // sessions.
    let tracking = cmd.action == Action::Install && claude_code::knows_tracking_hooks();
    let edited = edit(text.as_deref().unwrap_or("{}"), cmd, tracking)
        .with_context(|| format!("can't change {} (it's left as it was)", path.display()))?;
    for line in &edited.report {
        outln!("    {line}");
    }
    let Some(new) = edited.text else {
        outln!("    No settings changes needed");
        return Ok(());
    };
    if text.is_some() {
        let backup = backup_path(path);
        // Keeps the permissions: there can be keys in the settings.
        std::fs::copy(&target, &backup)
            .with_context(|| format!("can't write the backup {}", backup.display()))?;
        outln!("    Previous settings kept in {}", backup.display());
    }
    write_atomic(&target, &new).with_context(|| format!("can't write {}", target.display()))?;
    outln!("    Wrote {}", path.display());
    Ok(())
}

/// Next to `settings` itself, not to what it links to: that can be a repository.
fn backup_path(settings: &Path) -> PathBuf {
    let mut path = settings.as_os_str().to_owned();
    path.push(".claude-focus.bak");
    path.into()
}

struct Edited {
    /// The new contents. `None` when there's nothing to change.
    text: Option<String>,
    /// What was done, for the user.
    report: Vec<String>,
}

/// Pure: do `cmd` to the settings in `text`. `tracking`: also add the hooks for the
/// list of waiting sessions.
fn edit(text: &str, cmd: &HooksCmd, tracking: bool) -> Result<Edited> {
    let old: Value = serde_json::from_str(text).context("it is not valid JSON")?;
    let mut new = old.clone();
    let settings = new.as_object_mut().context("it is not a JSON object")?;
    let report = match cmd.action {
        Action::Install => add(settings, &cmd.command, tracking)?,
        Action::Uninstall => remove(settings, &cmd.command),
    };
    let text = (new != old).then(|| format!("{new:#}\n"));
    Ok(Edited { text, report })
}

/// Whether a hook's command is claude-focus, also one installed elsewhere.
/// With a space in it, it may be another program that is given such a path.
fn is_ours(hook: &Value, command: &str) -> bool {
    hook["command"].as_str().is_some_and(|c| {
        c == command || (c.ends_with("/claude-focus") && !c.contains(char::is_whitespace))
    })
}

/// The hooks in the entries of one event.
fn hooks_in(entries: &mut Value) -> impl Iterator<Item = &mut Value> {
    let entries = entries.as_array_mut().into_iter().flatten();
    entries
        .filter_map(|entry| entry.get_mut("hooks")?.as_array_mut())
        .flatten()
}

fn add(settings: &mut Map<String, Value>, command: &str, tracking: bool) -> Result<Vec<String>> {
    let mut report = Vec::new();
    let hooks = settings
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .context("\"hooks\" in it is not an object")?;

    // Claude Code runs the same command once, but two copies of us would both
    // alert.
    for (event, entries) in hooks.iter_mut() {
        for hook in hooks_in(entries).filter(|h| is_ours(h, command)) {
            if hook["command"] != command {
                report.push(format!("{event} hook ran {}, corrected", hook["command"]));
                hook["command"] = command.into();
            }
        }
    }

    let tracking_events = TRACKING_EVENTS.iter().filter(|_| tracking);
    for event in ["Notification", "SessionStart"]
        .iter()
        .chain(tracking_events)
    {
        let entries = hooks.entry(*event).or_insert_with(|| json!([]));
        if hooks_in(entries).any(|h| is_ours(h, command)) {
            report.push(format!("{event} hook already present, skipping"));
            continue;
        }
        let mut entry = json!({"hooks": [{"type": "command", "command": command}]});
        if *event == "Notification" {
            entry["matcher"] = "*".into();
        } else if TRACKING_EVENTS.contains(event) {
            entry["hooks"][0]["timeout"] = TRACKING_TIMEOUT_SECS.into();
        }
        entries
            .as_array_mut()
            .with_context(|| format!("hooks.{event} in it is not a list"))?
            .push(entry);
        report.push(format!("{event} hook added"));
    }
    Ok(report)
}

/// Remove only our own hook from each entry; an entry is dropped only once
/// nothing is left in it, so other tools' hooks that share an entry with ours
/// survive.
fn remove(settings: &mut Map<String, Value>, command: &str) -> Vec<String> {
    let mut report = Vec::new();
    let mut removed = Vec::new();
    if let Some(hooks) = settings.get_mut("hooks").and_then(Value::as_object_mut) {
        hooks.retain(|event, entries| {
            let Some(entries) = entries.as_array_mut() else {
                return true;
            };
            let mut found = false;
            entries.retain_mut(|entry| {
                let Some(inner) = entry.get_mut("hooks").and_then(Value::as_array_mut) else {
                    return true;
                };
                let before = inner.len();
                inner.retain(|hook| !is_ours(hook, command));
                let had_ours = inner.len() < before;
                found |= had_ours;
                !(had_ours && inner.is_empty())
            });
            if found {
                removed.push(event.clone());
            }
            !(found && entries.is_empty())
        });
        if !removed.is_empty() && hooks.is_empty() {
            settings.shift_remove("hooks");
        }
    }
    if removed.is_empty() {
        report.push("Hook not found, skipping".to_string());
    } else {
        report.push(format!("Removed hooks: {}", removed.join(", ")));
    }

    // Older versions of install.sh could turn off Claude's own terminal title
    // (they asked first), but nothing tells whether it was them or the user.
    const NO_TITLE: &str = "CLAUDE_CODE_DISABLE_TERMINAL_TITLE";
    if settings.get("env").is_some_and(|env| env[NO_TITLE] == "1") {
        report.push(format!(
            "Kept {NO_TITLE} in \"env\": an older claude-focus or you set it."
        ));
        report.push("Remove it if you want Claude's own terminal title back.".to_string());
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    const BIN: &str = "/home/u/.local/bin/claude-focus";

    fn cmd(args: &[&str]) -> HooksCmd {
        let mut args: Vec<String> = args.iter().map(ToString::to_string).collect();
        args.extend(["/x/settings.json".to_string(), BIN.to_string()]);
        parse(&args).unwrap()
    }

    /// The settings after `args`, and what was reported.
    fn run(text: &str, args: &[&str]) -> (Value, String) {
        let edited = edit(text, &cmd(args), false).unwrap();
        let new = edited.text.as_deref().unwrap_or(text);
        (serde_json::from_str(new).unwrap(), edited.report.join("\n"))
    }

    fn fails(text: &str) -> String {
        let error = edit(text, &cmd(&["install"]), false)
            .err()
            .expect("an error");
        format!("{error:#}")
    }

    /// One entry with a hook for each of `commands`.
    fn entry(commands: &[&str]) -> Value {
        let hooks: Vec<Value> = commands
            .iter()
            .map(|c| json!({"type": "command", "command": c}))
            .collect();
        json!({ "hooks": hooks })
    }

    #[test]
    fn install_adds_the_hooks_that_any_claude_code_knows() {
        let (new, _) = run("{}", &["install"]);
        assert_eq!(
            new,
            json!({"hooks": {
                "Notification": [{"matcher": "*", "hooks": [{"type": "command", "command": BIN}]}],
                "SessionStart": [{"hooks": [{"type": "command", "command": BIN}]}],
            }})
        );
    }

    #[test]
    fn install_with_tracking_adds_the_rest_with_a_timeout() {
        let edited = edit("{}", &cmd(&["install"]), true).unwrap();
        let new: Value = serde_json::from_str(&edited.text.unwrap()).unwrap();
        assert_eq!(new["hooks"].as_object().unwrap().len(), 11);
        for event in TRACKING_EVENTS {
            assert_eq!(
                new["hooks"][event],
                json!([{"hooks": [{"type": "command", "command": BIN, "timeout": 5}]}])
            );
        }
    }

    #[test]
    fn installing_again_changes_nothing() {
        let first = edit("{}", &cmd(&["install"]), true).unwrap();
        let again = edit(&first.text.unwrap(), &cmd(&["install"]), true).unwrap();
        assert_eq!(again.text, None);
        assert!(again.report.iter().all(|l| l.contains("already present")));
    }

    #[test]
    fn the_rest_of_the_file_stays_in_its_order() {
        let old = r#"{"z": 1, "hooks": {"Stop": [], "PreToolUse": []}, "a": "é", "b": [1.5]}"#;
        let new = edit(old, &cmd(&["install"]), false).unwrap().text.unwrap();
        let at = |s: &str| new.find(s).unwrap_or_else(|| panic!("{s} not in {new}"));
        let places = ["\"z\"", "\"Stop\"", "\"PreToolUse\"", "\"é\"", "1.5"].map(at);
        assert!(places.is_sorted(), "{new}");
        // Taking them out again gives the same file, laid out by us.
        let back = edit(&new, &cmd(&["uninstall"]), false)
            .unwrap()
            .text
            .unwrap();
        let old: Value = serde_json::from_str(old).unwrap();
        assert_eq!(back, format!("{old:#}\n"));
    }

    #[test]
    fn a_copy_installed_elsewhere_is_replaced_not_joined() {
        let old = json!({"hooks": {
            "Notification": [entry(&["other", "~/bin/claude-focus"]), entry(&[BIN])],
            "Stop": [entry(&["/opt/claude-focus"])],
        }});
        let (new, report) = run(&old.to_string(), &["install"]);
        assert_eq!(
            new["hooks"]["Notification"],
            json!([entry(&["other", BIN]), entry(&[BIN])])
        );
        // Also without `--tracking`: this one was there already.
        assert_eq!(new["hooks"]["Stop"], json!([entry(&[BIN])]));
        assert!(report.contains("Stop hook ran \"/opt/claude-focus\", corrected"));
    }

    #[test]
    fn hooks_of_other_programs_are_left_alone() {
        for other in [
            "claude-focus",
            "/usr/bin/not-claude-focus",
            "/usr/bin/claude-focus-extra",
            "tee -a /var/log/claude-focus",
        ] {
            let old = json!({"hooks": {"Notification": [entry(&[other])]}});
            let (new, _) = run(&old.to_string(), &["install"]);
            assert_eq!(new["hooks"]["Notification"][0], entry(&[other]));
            assert_eq!(new["hooks"]["Notification"][1]["hooks"][0]["command"], BIN);
            assert_eq!(run(&old.to_string(), &["uninstall"]).0, old, "{other}");
        }
    }

    #[test]
    fn uninstall_removes_ours_from_every_event() {
        let old = json!({"hooks": {
            "Notification": [entry(&[BIN, "shared"]), entry(&["/opt/claude-focus"])],
            "SomeFutureEvent": [entry(&[BIN])],
            "Stop": [entry(&["other"]), {"hooks": []}, "odd"],
            "Odd": 1,
        }});
        let (new, report) = run(&old.to_string(), &["uninstall"]);
        assert_eq!(
            new,
            json!({"hooks": {
                "Notification": [entry(&["shared"])],
                "Stop": [entry(&["other"]), {"hooks": []}, "odd"],
                "Odd": 1,
            }})
        );
        assert_eq!(report, "Removed hooks: Notification, SomeFutureEvent");
    }

    #[test]
    fn uninstall_leaves_nothing_empty_behind() {
        let old = json!({"hooks": {"Stop": [entry(&[BIN])]}});
        assert_eq!(run(&old.to_string(), &["uninstall"]).0, json!({}));
        let (_, report) = run(r#"{"hooks": {}}"#, &["uninstall"]);
        assert_eq!(report, "Hook not found, skipping");
    }

    #[test]
    fn uninstall_keeps_the_title_setting_and_tells_about_it() {
        for (value, told) in [("1", true), ("0", false)] {
            let old = json!({"env": {"CLAUDE_CODE_DISABLE_TERMINAL_TITLE": value}});
            let (new, report) = run(&old.to_string(), &["uninstall"]);
            assert_eq!(new, old);
            assert_eq!(report.contains("own terminal title back"), told);
        }
    }

    #[test]
    fn settings_of_another_shape_are_an_error() {
        assert!(fails("{ not json").contains("not valid JSON"));
        assert!(fails("[]").contains("not a JSON object"));
        assert!(fails(r#"{"hooks": []}"#).contains("\"hooks\" in it is not an object"));
        let error = fails(r#"{"hooks": {"Notification": {}}}"#);
        assert!(error.contains("hooks.Notification in it is not a list"));
    }

    #[test]
    fn wrong_arguments_show_what_the_scripts_look_for() {
        for args in [&[][..], &["install"], &["remove", "a", "b"]] {
            let args: Vec<String> = args.iter().map(ToString::to_string).collect();
            let usage = parse(&args).unwrap_err().to_string();
            assert!(usage.contains("hooks install"), "{usage}");
            assert!(usage.contains("hooks uninstall"), "{usage}");
        }
    }
}
