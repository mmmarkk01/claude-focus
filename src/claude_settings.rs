//! Claude Code's own `settings.json`: which hooks are registered in it, and
//! whether precise window matching is on. That needs a terminal title with our
//! tag in it, so Claude must not set its own.

use crate::dirs;
use crate::sessions::TRACKING_EVENTS;
use crate::{config_cmd, output::outln};
use anyhow::{bail, Context, Result};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

/// The variable that stops Claude from changing the terminal title.
const DISABLE_TITLE: &str = "CLAUDE_CODE_DISABLE_TERMINAL_TITLE";

pub struct ClaudeSettings {
    json: Value,
    /// The command install.sh registers for each event.
    hook_command: String,
}

impl ClaudeSettings {
    /// Read `~/.claude/settings.json`. `None` when it doesn't exist.
    pub fn load() -> Result<Option<Self>> {
        let (home, path) = location()?;
        let Some(text) = crate::config::read_text(&path)? else {
            return Ok(None);
        };
        Self::parse(&text, &home)
            .with_context(|| format!("{} is not valid JSON", path.display()))
            .map(Some)
    }

    fn parse(text: &str, home: &Path) -> serde_json::Result<Self> {
        Ok(Self {
            json: serde_json::from_str(text)?,
            // Not `join`: it must be the text that install.sh makes of $HOME.
            hook_command: format!("{}/.local/bin/claude-focus", home.display()),
        })
    }

    /// Whether our hook is registered for `event`, whatever its matcher.
    pub fn has_hook(&self, event: &str) -> bool {
        let entries = self.json["hooks"][event].as_array();
        entries
            .into_iter()
            .flatten()
            .filter_map(|entry| entry["hooks"].as_array())
            .flatten()
            .any(|hook| hook["command"] == self.hook_command)
    }

    /// The events for tracking waiting sessions that our hook isn't registered
    /// for.
    pub fn missing_tracking_hooks(&self) -> Vec<&'static str> {
        TRACKING_EVENTS
            .into_iter()
            .filter(|event| !self.has_hook(event))
            .collect()
    }

    /// Whether `env.CLAUDE_CODE_DISABLE_TERMINAL_TITLE` is "1", so whether
    /// precise matching is on.
    pub fn disables_terminal_title(&self) -> bool {
        self.json["env"][DISABLE_TITLE] == "1"
    }
}

/// HOME, and where the settings are in it.
fn location() -> Result<(PathBuf, PathBuf)> {
    let home = dirs::home().context("can't find settings.json: HOME isn't set")?;
    let path = home.join(".claude/settings.json");
    Ok((home, path))
}

/// Whether precise matching is on for new sessions.
pub fn precise_matching() -> Result<bool> {
    Ok(ClaudeSettings::load()?.is_some_and(|s| s.disables_terminal_title()))
}

/// Parse the words after `precise`: whether to turn it on or off, or neither.
pub fn parse_precise(args: &[String]) -> Result<Option<bool>> {
    match args {
        [] => Ok(None),
        [word] if word == "on" => Ok(Some(true)),
        [word] if word == "off" => Ok(Some(false)),
        _ => bail!("usage: claude-focus precise [on|off]"),
    }
}

/// Turn precise matching on or off, or tell which it is.
pub fn precise(wanted: Option<bool>) -> Result<()> {
    let is_on = precise_matching()?;
    let on = wanted.unwrap_or(is_on);
    // Don't touch the file for nothing: writing it also changes its layout.
    if on != is_on {
        let path = location()?.1;
        config_cmd::update(&path, "{}", |text| {
            with_title_disabled(text, on)
                .with_context(|| format!("can't change {}", path.display()))
        })?;
    }
    let word = if on { "on" } else { "off" };
    if wanted.is_some() {
        outln!("precise matching is {word} for Claude sessions that you start from now on");
    } else {
        outln!("precise matching is {word}");
    }
    Ok(())
}

/// The settings in `text`, with Claude's own terminal title disabled or not.
fn with_title_disabled(text: &str, disabled: bool) -> Result<String> {
    let mut settings: Map<String, Value> = serde_json::from_str(text)?;
    let env = settings
        .entry("env")
        .or_insert_with(|| Map::new().into())
        .as_object_mut()
        .context("its \"env\" isn't an object")?;
    if disabled {
        env.insert(DISABLE_TITLE.into(), "1".into());
    } else {
        // Not `remove`, which moves the last one into its place.
        env.shift_remove(DISABLE_TITLE);
        if env.is_empty() {
            settings.shift_remove("env");
        }
    }
    let end = if text.ends_with('\n') { "\n" } else { "" };
    Ok(serde_json::to_string_pretty(&settings)? + end)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(json: &str) -> ClaudeSettings {
        ClaudeSettings::parse(json, Path::new("/home/u")).unwrap()
    }

    /// Settings with one hook, `command`, for `event`.
    fn with_hook(event: &str, command: &str) -> ClaudeSettings {
        settings(&format!(
            r#"{{"hooks":{{"{event}":[{{"matcher":"*","hooks":[{{"type":"command","command":"{command}"}}]}}]}}}}"#
        ))
    }

    #[test]
    fn finds_the_hook_of_an_event() {
        let s = with_hook("Notification", "/home/u/.local/bin/claude-focus");
        assert!(s.has_hook("Notification"));
        assert!(!s.has_hook("SessionStart"));
    }

    #[test]
    fn another_command_is_not_our_hook() {
        // Comparing only the end of the path would wrongly accept the first.
        for command in ["/usr/bin/not-claude-focus", "claude-focus"] {
            let s = with_hook("Notification", command);
            assert!(!s.has_hook("Notification"), "{command}");
        }
    }

    #[test]
    fn finds_the_hook_next_to_others() {
        let s = settings(
            r#"{"hooks":{"Stop":[{"hooks":[{"command":"a"}]},{"matcher":"x"},
                {"hooks":[{"command":"b"},{"command":"/home/u/.local/bin/claude-focus"}]}]}}"#,
        );
        assert!(s.has_hook("Stop"));
    }

    #[test]
    fn odd_shapes_have_no_hook() {
        for json in ["{}", "[]", r#"{"hooks":[]}"#, r#"{"hooks":{"Stop":{}}}"#] {
            assert!(!settings(json).has_hook("Stop"), "{json}");
        }
    }

    #[test]
    fn broken_json_is_an_error() {
        assert!(ClaudeSettings::parse("{not json", Path::new("/")).is_err());
    }

    #[test]
    fn names_the_tracking_hooks_that_are_missing() {
        assert_eq!(settings("{}").missing_tracking_hooks(), TRACKING_EVENTS);
        let missing = with_hook("Stop", "/home/u/.local/bin/claude-focus").missing_tracking_hooks();
        assert_eq!(missing.len(), TRACKING_EVENTS.len() - 1);
        assert!(!missing.contains(&"Stop"));
    }

    #[test]
    fn terminal_title_is_only_disabled_by_1() {
        let env = |value: &str| {
            settings(&format!(
                r#"{{"env":{{"CLAUDE_CODE_DISABLE_TERMINAL_TITLE":{value}}}}}"#
            ))
        };
        assert!(env("\"1\"").disables_terminal_title());
        assert!(!env("\"0\"").disables_terminal_title());
        assert!(!env("1").disables_terminal_title());
        assert!(!settings("{}").disables_terminal_title());
    }
}
