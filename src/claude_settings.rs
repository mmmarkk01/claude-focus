//! Claude Code's own `settings.json`: which hooks are registered in it.

use crate::dirs;
use crate::installed::hook_command;
use crate::sessions::TRACKING_EVENTS;
use anyhow::{Context, Result};
use serde_json::Value;
use std::path::PathBuf;

/// `~/.claude/settings.json`.
pub fn path() -> Result<PathBuf> {
    let home = dirs::home().context("can't find settings.json: HOME isn't set")?;
    Ok(home.join(".claude/settings.json"))
}

pub struct ClaudeSettings {
    json: Value,
    /// The command that install.sh and `setup` register for each event.
    hook_command: String,
}

impl ClaudeSettings {
    /// Read `~/.claude/settings.json`. `None` when it doesn't exist.
    pub fn load() -> Result<Option<Self>> {
        let path = path()?;
        let Some(text) = crate::config::read_text(&path)? else {
            return Ok(None);
        };
        Self::parse(&text, hook_command().unwrap_or_default())
            .with_context(|| format!("{} is not valid JSON", path.display()))
            .map(Some)
    }

    fn parse(text: &str, hook_command: String) -> serde_json::Result<Self> {
        Ok(Self {
            json: serde_json::from_str(text)?,
            hook_command,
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
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(json: &str) -> ClaudeSettings {
        ClaudeSettings::parse(json, "/home/u/.local/bin/claude-focus".into()).unwrap()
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
        assert!(ClaudeSettings::parse("{not json", String::new()).is_err());
    }

    #[test]
    fn names_the_tracking_hooks_that_are_missing() {
        assert_eq!(settings("{}").missing_tracking_hooks(), TRACKING_EVENTS);
        let missing = with_hook("Stop", "/home/u/.local/bin/claude-focus").missing_tracking_hooks();
        assert_eq!(missing.len(), TRACKING_EVENTS.len() - 1);
        assert!(!missing.contains(&"Stop"));
    }
}
