use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Deserialize, Serialize, Clone, PartialEq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    #[default]
    Both,
    FocusOnly,
    NotifyOnly,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Config {
    /// Master switch. When false the Notification hook does nothing (the hook
    /// stays registered; SessionStart title tagging still runs). Missing key =
    /// on, so configs written before this field existed keep working.
    #[serde(default = "default_true")]
    pub enabled: bool,

    #[serde(default)]
    pub mode: Mode,

    #[serde(default = "default_notify_types")]
    pub notify_types: Vec<String>,

    #[serde(default = "default_timeout")]
    pub notification_timeout_ms: u32,

    /// How long a permission prompt, question or plan may stay open before we
    /// alert. Claude Code's own Notification comes about 6 s after it opened;
    /// with a longer delay than that, we alert on the Notification.
    #[serde(default = "default_alert_delay")]
    pub alert_delay_ms: u32,

    #[serde(default)]
    pub play_sound: bool,

    #[serde(default = "default_sound_file")]
    pub sound_file: Option<String>,

    #[serde(default)]
    pub quiet_hours: Option<String>,

    /// Track which sessions are waiting and list them in the GNOME top bar.
    #[serde(default = "default_true")]
    pub waiting_list: bool,

    /// Show what each waiting session asked (the command, the question).
    #[serde(default = "default_true")]
    pub waiting_details: bool,

    /// Let the GNOME tile check GitHub for a newer release (about every 6
    /// hours). Manual checks (`claude-focus update --check`) work either way.
    #[serde(default = "default_true")]
    pub check_for_updates: bool,
}

/// Every notification type Claude Code emits that claude-focus understands.
pub const ALL_TYPES: [&str; 4] = [
    "permission_prompt",
    "idle_prompt",
    "elicitation_dialog",
    "auth_success",
];

fn default_true() -> bool {
    true
}

fn default_notify_types() -> Vec<String> {
    vec![
        "permission_prompt".into(),
        "idle_prompt".into(),
        "elicitation_dialog".into(),
    ]
}

fn default_timeout() -> u32 {
    5000
}

fn default_alert_delay() -> u32 {
    1000
}

fn default_sound_file() -> Option<String> {
    Some("/usr/share/sounds/freedesktop/stereo/bell.oga".into())
}

impl Default for Config {
    fn default() -> Self {
        Config {
            enabled: true,
            mode: Mode::default(),
            notify_types: default_notify_types(),
            notification_timeout_ms: default_timeout(),
            alert_delay_ms: default_alert_delay(),
            play_sound: false,
            sound_file: default_sound_file(),
            quiet_hours: None,
            waiting_list: true,
            waiting_details: true,
            check_for_updates: true,
        }
    }
}

/// Parse config from a TOML string. On a parse error, print the error (which
/// carries line/column) to stderr and fall back to defaults — never panic,
/// never silently discard config without a signal.
pub fn parse_config_or_default(contents: &str) -> Config {
    match toml::from_str(contents) {
        Ok(cfg) => cfg,
        Err(e) => {
            eprintln!(
                "claude-focus: invalid config at {}, using defaults: {e}",
                config_path().display()
            );
            Config::default()
        }
    }
}

pub fn load_config() -> Config {
    let path = config_path();
    match std::fs::read_to_string(&path) {
        Ok(contents) => parse_config_or_default(&contents),
        Err(_) => Config::default(),
    }
}

pub fn config_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/home".into());
    let xdg = std::env::var("XDG_CONFIG_HOME").ok();
    config_path_from(&home, xdg.as_deref())
}

/// Resolve the config path. XDG_CONFIG_HOME wins only when set AND non-empty
/// (the XDG spec treats empty as unset; Rust's env::var returns Ok("") for an
/// empty var, so we must guard explicitly). Otherwise fall back to $HOME/.config.
fn config_path_from(home: &str, xdg: Option<&str>) -> PathBuf {
    let base = match xdg {
        Some(x) if !x.is_empty() => PathBuf::from(x),
        _ => PathBuf::from(home).join(".config"),
    };
    base.join("claude-focus").join("config.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_config_parses() {
        let cfg = parse_config_or_default("mode = \"notify-only\"\n");
        assert_eq!(cfg.mode, Mode::NotifyOnly);
    }

    #[test]
    fn invalid_config_falls_back_to_defaults() {
        // A broken table header must yield defaults, never a panic.
        let cfg = parse_config_or_default("mode = \"notify-only\"\n[ broken");
        assert_eq!(cfg.mode, Mode::default()); // Mode::Both
    }

    #[test]
    fn xdg_set_nonempty_wins() {
        assert_eq!(
            config_path_from("/home/u", Some("/cfg")),
            std::path::PathBuf::from("/cfg/claude-focus/config.toml")
        );
    }

    #[test]
    fn xdg_empty_falls_back_to_home() {
        // Per the XDG spec, an empty value means "unset".
        assert_eq!(
            config_path_from("/home/u", Some("")),
            std::path::PathBuf::from("/home/u/.config/claude-focus/config.toml")
        );
    }

    #[test]
    fn xdg_unset_falls_back_to_home() {
        assert_eq!(
            config_path_from("/home/u", None),
            std::path::PathBuf::from("/home/u/.config/claude-focus/config.toml")
        );
    }

    #[test]
    fn enabled_defaults_to_true_when_missing() {
        // Configs written before the master switch existed must stay on.
        assert!(parse_config_or_default("mode = \"both\"\n").enabled);
        assert!(Config::default().enabled);
    }

    #[test]
    fn enabled_false_parses() {
        assert!(!parse_config_or_default("enabled = false\n").enabled);
    }

    #[test]
    fn quiet_hours_parses_when_present() {
        let cfg = parse_config_or_default("quiet_hours = \"22:00-08:00\"\n");
        assert_eq!(cfg.quiet_hours.as_deref(), Some("22:00-08:00"));
    }

    #[test]
    fn quiet_hours_defaults_to_none() {
        let cfg = parse_config_or_default("");
        assert_eq!(cfg.quiet_hours, None);
    }
}
