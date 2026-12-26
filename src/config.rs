use crate::border::{self, Color, Flash};
use crate::dirs;
use crate::notification::{NotificationType, Urgency};
use crate::output::errln;
use crate::quiet_hours::QuietHours;
use anyhow::{anyhow, Context, Error, Result};
use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    #[default]
    Both,
    FocusOnly,
    NotifyOnly,
}

impl Mode {
    /// Whether an alert raises the window.
    pub fn focuses(self) -> bool {
        matches!(self, Self::Both | Self::FocusOnly)
    }

    /// Whether an alert shows a banner (and plays the sound).
    pub fn notifies(self) -> bool {
        matches!(self, Self::Both | Self::NotifyOnly)
    }
}

/// Settings for one type of notification: `[notify.<type>]` in the file. What it
/// leaves out is as for the other types.
#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct TypeConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub urgency: Option<Urgency>,
    /// The banner's title. The project's name still follows it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// A sound file, or `NO_SOUND`. `play_sound` is the switch for this one too.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sound: Option<String>,
    /// Alert during Do Not Disturb too, if the urgency is critical.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ignore_dnd: Option<bool>,
    /// Whatever else is there: a typo, or a setting for all types that ended up
    /// below the `[notify.<type>]` line.
    #[serde(flatten, skip_serializing)]
    unknown: BTreeMap<String, IgnoredAny>,
}

/// The settings in a `TypeConfig`.
pub const TYPE_KEYS: [&str; 4] = ["urgency", "title", "sound", "ignore_dnd"];

/// The `sound` of a type that is to have none.
pub const NO_SOUND: &str = "none";

/// All settings but `[notify]`, in the order that `config` shows them.
pub const KEYS: [&str; 16] = [
    "enabled",
    "mode",
    "notify_types",
    "notification_timeout_ms",
    "border_width",
    "border_color",
    "alert_delay_ms",
    "alert_interval_ms",
    "play_sound",
    "sound_file",
    "quiet_hours",
    "waiting_list",
    "waiting_details",
    "extra_terminals",
    "check_for_updates",
    "debug_log",
];

pub const MAX_TIMEOUT_MS: u32 = 600_000;
pub const MAX_ALERT_DELAY_MS: u32 = 60_000;
pub const MAX_ALERT_INTERVAL_MS: u32 = 600_000;

/// The settings. A key that the file leaves out has its value from `default`,
/// so a config from before the key existed keeps working.
#[derive(Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Config {
    /// Master switch. When false the Notification hook does nothing (the hook
    /// stays registered; SessionStart title tagging still runs).
    pub enabled: bool,
    pub mode: Mode,
    pub notify_types: Vec<NotificationType>,
    pub notification_timeout_ms: u32,
    pub border_width: u32,
    pub border_color: String,
    /// How long a permission prompt, question or plan may stay open before we
    /// alert. Claude Code's own Notification comes about 6 s after it opened;
    /// with a longer delay than that, we alert on the Notification.
    pub alert_delay_ms: u32,
    /// Within this time of an alert, the next one of its type is only a banner.
    pub alert_interval_ms: u32,
    pub play_sound: bool,
    pub sound_file: Option<String>,
    pub quiet_hours: Option<String>,
    /// Track which sessions are waiting and list them in the GNOME top bar.
    pub waiting_list: bool,
    /// Show what each waiting session asked (the command, the question).
    pub waiting_details: bool,
    /// The process names of terminals that `process_tree.rs` doesn't know. The
    /// GNOME extension reads them too, as it only raises windows of terminals.
    pub extra_terminals: Vec<String>,
    /// Let the GNOME tile check GitHub for a newer release (about every 6
    /// hours). Manual checks (`claude-focus update --check`) work either way.
    pub check_for_updates: bool,
    /// Write down what alerts do (see `debug_log.rs`).
    pub debug_log: bool,
    /// What is different for some types. Whether they alert at all is up to
    /// `notify_types`.
    pub notify: BTreeMap<NotificationType, TypeConfig>,
    /// Not a setting: whether these are the defaults because the user's file
    /// can't be used. Alerts then say so.
    #[serde(skip)]
    pub file_ignored: bool,
    /// Not a setting either: what the file has that can't be used, and what
    /// happens instead.
    #[serde(skip)]
    pub problems: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: Mode::default(),
            notify_types: vec![
                NotificationType::PermissionPrompt,
                NotificationType::IdlePrompt,
                NotificationType::ElicitationDialog,
            ],
            notification_timeout_ms: 5000,
            border_width: 3,
            border_color: Color::default().to_string(),
            alert_delay_ms: 1000,
            alert_interval_ms: 10_000,
            play_sound: false,
            sound_file: Some("/usr/share/sounds/freedesktop/stereo/bell.oga".into()),
            quiet_hours: None,
            waiting_list: true,
            waiting_details: true,
            extra_terminals: Vec::new(),
            check_for_updates: true,
            debug_log: false,
            notify: BTreeMap::new(),
            file_ignored: false,
            problems: Vec::new(),
        }
    }
}

impl Config {
    /// Whether to alert for this type of notification. An empty type (Claude
    /// Code sent none) only counts when it's listed, like any other.
    pub fn alerts_for(&self, notification_type: &NotificationType) -> bool {
        self.notify_types.contains(notification_type)
    }

    fn own<'a, T>(
        &'a self,
        notification_type: &NotificationType,
        setting: impl Fn(&'a TypeConfig) -> Option<T>,
    ) -> Option<T> {
        self.notify.get(notification_type).and_then(setting)
    }

    pub fn urgency_for(&self, notification_type: &NotificationType) -> Urgency {
        self.own(notification_type, |own| own.urgency)
            .unwrap_or_else(|| notification_type.banner().urgency)
    }

    /// The banner's title, without the project's name.
    pub fn title_for(&self, notification_type: &NotificationType) -> &str {
        self.own(notification_type, |own| own.title.as_deref())
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| notification_type.banner().title)
    }

    /// The file to play, if any.
    pub fn sound_for(&self, notification_type: &NotificationType) -> Option<&str> {
        let own = self.own(notification_type, |own| own.sound.as_deref());
        own.or(self.sound_file.as_deref())
            .filter(|_| self.play_sound && own != Some(NO_SOUND))
    }

    /// Whether to alert during Do Not Disturb. GNOME then shows no banner that
    /// isn't critical, so for any other the answer is no.
    pub fn ignores_dnd(&self, notification_type: &NotificationType) -> bool {
        self.own(notification_type, |own| own.ignore_dnd) == Some(true)
            && self.urgency_for(notification_type) == Urgency::Critical
    }

    /// `quiet_hours`, if set.
    pub fn quiet_window(&self) -> Option<QuietHours> {
        self.quiet_hours.as_deref()?.parse().ok()
    }

    /// The border that flashes around the window.
    pub fn flash(&self) -> Flash {
        Flash {
            duration_ms: self.notification_timeout_ms.min(border::MAX_DURATION_MS),
            width: self.border_width.min(border::MAX_WIDTH.into()) as u8,
            color: self.border_color.parse().unwrap_or_default(),
        }
    }

    /// Parse a config file's contents. The result only has values that can be used:
    /// see `problems` for the others.
    pub fn parse(contents: &str) -> Result<Self> {
        let describe =
            |e: toml::de::Error| anyhow!(describe_toml_error(e.message(), &e.to_string()));
        let mut config: Self = toml::from_str(contents).map_err(describe)?;
        // Not a flattened field in `Config`: errors would lose their position.
        let keys: BTreeMap<String, IgnoredAny> = toml::from_str(contents).map_err(describe)?;
        config.problems = keys
            .keys()
            .filter(|key| !KEYS.contains(&key.as_str()) && *key != "notify")
            .map(|key| {
                format!("unknown setting {key:?}: `claude-focus config` shows the ones there are")
            })
            .collect();
        config.replace_unusable();
        Ok(config)
    }

    /// Replace each value that can't be used, and add what's wrong with it to
    /// `problems`.
    fn replace_unusable(&mut self) {
        let problems = &mut self.problems;
        // Kept, as they do no harm. An empty name is no mistake: it stands for a
        // notification without a type.
        for notification_type in &self.notify_types {
            if let Some(e) = unknown_type(notification_type) {
                problems.push(format!("notify_types has an {e}"));
            }
        }
        self.extra_terminals.retain(|name| {
            let usable = can_be_process_name(name);
            if !usable {
                problems.push(format!(
                    "extra_terminals needs names without a folder, so {name:?} is ignored"
                ));
            }
            usable
        });
        for (key, value, max) in [
            (
                "notification_timeout_ms",
                &mut self.notification_timeout_ms,
                MAX_TIMEOUT_MS,
            ),
            (
                "border_width",
                &mut self.border_width,
                border::MAX_WIDTH.into(),
            ),
            (
                "alert_delay_ms",
                &mut self.alert_delay_ms,
                MAX_ALERT_DELAY_MS,
            ),
            (
                "alert_interval_ms",
                &mut self.alert_interval_ms,
                MAX_ALERT_INTERVAL_MS,
            ),
        ] {
            if *value > max {
                problems.push(format!("{key} {value} is too high, so it is {max}"));
                *value = max;
            }
        }
        let color = self.border_color.parse().unwrap_or_else(|e| {
            let default = Color::default();
            problems.push(format!("border_color {e}, so it is \"{default}\""));
            default
        });
        self.border_color = color.to_string();
        // A typo must not silence alerts.
        if let Some(Err(e)) = self.quiet_hours.as_deref().map(str::parse::<QuietHours>) {
            problems.push(format!("quiet_hours {e}, so it is ignored"));
            self.quiet_hours = None;
        }
        for (notification_type, own) in &self.notify {
            problems.extend(unknown_type(notification_type).map(|e| e.to_string()));
            problems.extend(own.unknown.keys().map(|key| {
                format!(
                    "unknown setting {key:?} below [notify.{notification_type}]: expected any of {} (settings for all types go above the first [notify] line)",
                    TYPE_KEYS.join(", ")
                )
            }));
        }
    }

    /// The user's settings, or the defaults when there are none. Also the
    /// defaults when the file can't be used, but that is said on stderr and in
    /// each alert, which may then do what the user turned off.
    pub fn load() -> Self {
        Self::load_file().unwrap_or_else(|e| {
            errln!("claude-focus: using the default settings: {e:#}");
            Self {
                file_ignored: true,
                ..Self::default()
            }
        })
    }

    /// `load`, but with an error when the file can't be used.
    pub fn load_file() -> Result<Self> {
        let path = config_path()?;
        match read_text(&path)? {
            Some(contents) => Self::parse(&contents)
                .with_context(|| format!("invalid config at {}", path.display())),
            None => Ok(Self::default()),
        }
    }
}

/// Whether a terminal's process can have this name. The kernel leaves out the
/// program's folder.
pub fn can_be_process_name(name: &str) -> bool {
    !name.trim().is_empty() && !name.contains('/')
}

/// The error for a type that we don't know, so most likely a typo that never
/// matches.
fn unknown_type(notification_type: &NotificationType) -> Option<Error> {
    match notification_type {
        NotificationType::Other(name) if !name.is_empty() => {
            Some(NotificationType::unknown_error(name))
        }
        _ => None,
    }
}

/// A TOML error with its reason right after the position, then the quoted line
/// from the file. toml prints the reason last, on lines of its own that aren't
/// indented, and the settings window drops those.
pub fn describe_toml_error(message: &str, full: &str) -> String {
    let before_reason = full.trim_end().strip_suffix(message).unwrap_or_default();
    match before_reason.trim_end().split_once('\n') {
        Some((position, excerpt)) => format!("{position}: {message}\n{excerpt}"),
        None => message.to_string(),
    }
}

/// Read a file: `None` only when it doesn't exist. Any other failure
/// (permissions, a directory, invalid UTF-8) is an error the user must see, not
/// "not created yet".
pub fn read_text(path: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("can't read {}", path.display())),
    }
}

/// Where the config file is, whether or not it exists.
pub fn config_path() -> Result<PathBuf> {
    dirs::config()
        .map(|dir| dir.join("config.toml"))
        .context("can't find the config file: neither XDG_CONFIG_HOME nor HOME is set")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(contents: &str) -> Config {
        Config::parse(contents).unwrap()
    }

    #[test]
    fn a_type_has_its_own_sound_only_if_sound_is_on() {
        let sounds = |play_sound: bool| {
            let config = parse(&format!(
                "play_sound = {play_sound}\nsound_file = \"/all.oga\"\n\
                 [notify.permission_prompt]\nsound = \"/own.oga\"\n\
                 [notify.idle_prompt]\nsound = \"none\"\n"
            ));
            ["permission_prompt", "idle_prompt", "elicitation_dialog"]
                .map(|t| config.sound_for(&t.into()).map(str::to_string))
        };
        let file = |name: &str| Some(name.to_string());
        assert_eq!(sounds(true), [file("/own.oga"), None, file("/all.oga")]);
        assert_eq!(sounds(false), [None, None, None]);
    }

    #[test]
    fn valid_config_parses() {
        assert_eq!(parse("mode = \"notify-only\"\n").mode, Mode::NotifyOnly);
    }

    #[test]
    fn a_missing_key_has_its_default() {
        // Configs written before the master switch existed must stay on.
        let cfg = parse("mode = \"focus-only\"\n");
        assert!(cfg.enabled);
        assert_eq!(cfg.notification_timeout_ms, 5000);
        assert!(cfg.sound_file.is_some());
        assert_eq!(cfg.quiet_hours, None);
    }

    #[test]
    fn enabled_false_parses() {
        assert!(!parse("enabled = false\n").enabled);
    }

    #[test]
    fn the_modes_say_what_an_alert_does() {
        let does = |mode: Mode| (mode.focuses(), mode.notifies());
        assert_eq!(does(Mode::Both), (true, true));
        assert_eq!(does(Mode::FocusOnly), (true, false));
        assert_eq!(does(Mode::NotifyOnly), (false, true));
    }

    #[test]
    fn alerts_only_for_the_listed_types() {
        let cfg = parse("notify_types = [\"idle_prompt\"]\n");
        assert!(cfg.alerts_for(&NotificationType::IdlePrompt));
        assert!(!cfg.alerts_for(&NotificationType::AuthSuccess));
        // Claude Code sent no type.
        assert!(!cfg.alerts_for(&"".into()));
        assert!(parse("notify_types = [\"\"]\n").alerts_for(&"".into()));
        // The names are matched as they are.
        let cfg = parse("notify_types = [\"Idle_Prompt\"]\n");
        assert!(!cfg.alerts_for(&NotificationType::IdlePrompt));
        let none = parse("notify_types = []\n");
        for t in NotificationType::CONFIGURABLE {
            assert!(!none.alerts_for(&t), "{t}");
        }
    }

    #[test]
    fn an_unknown_type_leaves_the_config_usable() {
        let cfg = parse("notify_types = [\"brand_new\", \"idle_prompt\"]\nenabled = false\n");
        assert!(!cfg.enabled);
        assert!(cfg.alerts_for(&NotificationType::IdlePrompt));
        assert!(cfg.alerts_for(&"brand_new".into()));
    }

    #[test]
    fn a_name_that_is_no_type_is_a_problem() {
        let config = parse("notify_types = [\"permision_prompt\", \"Idle_Prompt\"]\n");
        let expected =
            "expected any of permission_prompt, idle_prompt, elicitation_dialog, auth_success";
        assert_eq!(
            config.problems,
            [
                format!(
                    "notify_types has an unknown notification type \"permision_prompt\": {expected}"
                ),
                format!(
                    "notify_types has an unknown notification type \"Idle_Prompt\": {expected}"
                ),
            ]
        );
        // These can alert: a type that `config set` doesn't take, and no type.
        let config = parse("notify_types = [\"elicitation_complete\", \"\"]\n");
        assert_eq!(config.problems, [""; 0]);
    }

    #[test]
    fn an_extra_terminal_that_cannot_be_is_left_out() {
        let config = parse("extra_terminals = [\"/usr/bin/rio\", \"code\", \"\"]\n");
        assert_eq!(config.extra_terminals, ["code"]);
        let problem = |name: &str| {
            format!("extra_terminals needs names without a folder, so \"{name}\" is ignored")
        };
        assert_eq!(config.problems, [problem("/usr/bin/rio"), problem("")]);
    }

    #[test]
    fn every_setting_is_a_known_one() {
        let config = serde_json::to_value(Config::default()).unwrap();
        let mut expected = KEYS.to_vec();
        expected.push("notify");
        expected.sort_unstable();
        let mut settings: Vec<_> = config.as_object().unwrap().keys().collect();
        settings.sort_unstable();
        assert_eq!(settings, expected);
    }

    #[test]
    fn an_unknown_setting_is_a_problem_and_nothing_more() {
        let config = parse("play_sounds = true\nenabled = false\n[notfy.idle_prompt]\n");
        assert!(!config.enabled);
        let problem = |name: &str| {
            format!("unknown setting \"{name}\": `claude-focus config` shows the ones there are")
        };
        assert_eq!(config.problems, [problem("notfy"), problem("play_sounds")]);
    }

    #[test]
    fn a_number_that_is_too_high_becomes_the_highest() {
        for (key, max) in [
            ("notification_timeout_ms", 600_000),
            ("border_width", 50),
            ("alert_delay_ms", 60_000),
            ("alert_interval_ms", 600_000),
        ] {
            let value = |n: u32| {
                let config = parse(&format!("enabled = false\n{key} = {n}\n"));
                assert!(!config.enabled);
                let value = serde_json::to_value(&config).unwrap()[key].clone();
                (value, config.problems.join(", "))
            };
            assert_eq!(value(max), (max.into(), String::new()));
            for n in [max + 1, 4_000_000_000] {
                let problem = format!("{key} {n} is too high, so it is {max}");
                assert_eq!(value(n), (max.into(), problem));
            }
        }
    }

    #[test]
    fn a_border_flashes_for_a_minute_at_most() {
        let duration = |ms: u32| {
            let config = parse(&format!("notification_timeout_ms = {ms}\n"));
            // The banner may stay longer.
            assert_eq!(config.notification_timeout_ms, ms);
            assert_eq!(config.problems, [""; 0]);
            config.flash().duration_ms
        };
        assert_eq!(duration(8000), 8000);
        assert_eq!(duration(60_000), 60_000);
        assert_eq!(duration(600_000), 60_000);
    }

    #[test]
    fn malformed_quiet_hours_are_never_quiet() {
        assert!(parse("quiet_hours = \"22:00-08:00\"\n")
            .quiet_window()
            .is_some());
        let cfg = parse("quiet_hours = \"late\"\n");
        assert_eq!(cfg.quiet_window(), None);
        assert_eq!(
            cfg.problems,
            ["quiet_hours \"late\" isn't \"HH:MM-HH:MM\", so it is ignored"]
        );
    }

    #[test]
    fn a_color_that_cannot_be_is_the_default() {
        let color = |color: &str| {
            let config = parse(&format!("enabled = false\nborder_color = \"{color}\"\n"));
            assert!(!config.enabled);
            assert_eq!(config.flash().color.to_string(), config.border_color);
            (config.border_color, config.problems.join(", "))
        };
        assert_eq!(color("FF8800"), ("#ff8800".into(), String::new()));
        let problem = "border_color \"orange\" isn't \"#rrggbb\", so it is \"#00ff41\"";
        assert_eq!(color("orange"), ("#00ff41".into(), problem.into()));
    }

    #[test]
    fn a_toml_reason_is_next_to_the_position() {
        // toml 0.8 gave the first in two lines, and none for the second.
        for contents in ["[ broken\n", "mode ="] {
            let e = toml::from_str::<Config>(contents).unwrap_err();
            assert!(!e.message().is_empty(), "{e:?}");
            let text = describe_toml_error(e.message(), &e.to_string());
            let first = text.lines().next().unwrap_or_default();
            assert!(
                first.starts_with("TOML parse error at line 1, column "),
                "{text}"
            );
            assert!(first.ends_with(&format!(": {}", e.message())), "{text}");
            assert!(
                text.contains(&format!("1 | {}", contents.trim_end())),
                "{text}"
            );
        }
    }

    #[test]
    fn a_toml_error_without_a_position_is_its_reason() {
        let e = <toml::de::Error as serde::de::Error>::custom("no position");
        assert_eq!(
            describe_toml_error(e.message(), &e.to_string()),
            "no position"
        );
    }
}
