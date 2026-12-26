//! `claude-focus config …`, `on` and `off`: the one place that writes the
//! config file. The GNOME Quick Settings toggle and the preferences window call
//! these instead of parsing TOML themselves, so there is a single parser and a
//! single validator.
//!
//! Writes go through `toml_edit` so the user's comments and layout survive, are
//! validated against the real `Config` before anything touches disk, and land
//! atomically (temp file + rename) so a hook firing mid-save never reads a
//! half-written file.

use crate::border::{Color, MAX_WIDTH};
use crate::config::{
    can_be_process_name, config_path, describe_toml_error, read_text, Config, Mode, KEYS,
    MAX_ALERT_DELAY_MS, MAX_ALERT_INTERVAL_MS, MAX_TIMEOUT_MS, TYPE_KEYS,
};
use crate::debug_log;
use crate::files::{resolve_symlinks, write_atomic};
use crate::notification::{Banner, NotificationType, Urgency};
use crate::output::outln;
use crate::quiet_hours::QuietHours;
use anyhow::{anyhow, bail, ensure, Context, Result};
use serde::de::IntoDeserializer;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use toml_edit::{DocumentMut, InlineTable, Item, RawString, Table, TableLike, Value};

/// Bumped whenever the JSON shape of `config get --json` or the meaning of a
/// `config set` key changes incompatibly. The UI refuses to drive a binary
/// whose `api` is lower than the one it was written for.
pub const API_VERSION: u32 = 1;

/// Seed for a config file that doesn't exist yet, so the first `set` writes the
/// commented template rather than a bare one-line file.
const TEMPLATE: &str = include_str!("../config/claude-focus.toml");

#[derive(Debug, PartialEq, Eq)]
pub enum ConfigCmd {
    Get { json: bool },
    Set { key: String, value: String },
    Unset { key: String },
    Path,
}

/// Parse the words after `config`. Err carries a usage message.
pub fn parse(args: &[String]) -> Result<ConfigCmd> {
    let rest: Vec<&str> = args.iter().map(String::as_str).collect();
    match rest.as_slice() {
        [] | ["get"] => Ok(ConfigCmd::Get { json: false }),
        ["get", "--json"] | ["--json"] => Ok(ConfigCmd::Get { json: true }),
        ["set", key, value] => Ok(ConfigCmd::Set {
            key: key.to_string(),
            value: value.to_string(),
        }),
        // As with an unquoted #ff8800, which the shell leaves out.
        ["set", key] => bail!("no value for {key} (one that starts with # needs quotes)"),
        ["unset", key] => Ok(ConfigCmd::Unset {
            key: key.to_string(),
        }),
        ["path"] => Ok(ConfigCmd::Path),
        _ => bail!(usage()),
    }
}

fn usage() -> String {
    format!(
        "usage:\n  \
         claude-focus config [get] [--json]\n  \
         claude-focus config set <key> <value>\n  \
         claude-focus config unset <key>\n  \
         claude-focus config path\n\n\
         keys: {}\n\n\
         For one type of notification: notify.<type>.<key>\n\
         types: {}\n\
         keys: {}",
        KEYS.join(", "),
        NotificationType::CONFIGURABLE
            .each_ref()
            .map(NotificationType::name)
            .join(", "),
        TYPE_KEYS.join(", ")
    )
}

/// Run a config command against the real config path.
pub fn run(cmd: ConfigCmd) -> Result<()> {
    let path = config_path()?;
    match cmd {
        ConfigCmd::Get { json } => {
            let target = resolve_symlinks(&path).unwrap_or_else(|_| path.clone());
            let report = Report::new(&path, &target, read_text(&target));
            if json {
                let mut report = serde_json::to_value(&report)?;
                report.sort_all_objects();
                outln!("{report:#}");
            } else {
                outln!("{report}");
            }
        }
        ConfigCmd::Path => outln!("{}", path.display()),
        ConfigCmd::Set { key, value } => {
            update(&path, |c| apply_set(c, &key, &value))?;
            outln!("{key} updated");
            if let Some(why) = why_no_effect(&Config::load_file()?, &key) {
                outln!("note: {why}");
            }
        }
        ConfigCmd::Unset { key } => {
            update(&path, |c| apply_unset(c, &key))?;
            outln!("{key} reset to default");
        }
    }
    Ok(())
}

/// `on` / `off`.
pub fn set_enabled(on: bool) -> Result<()> {
    update(&config_path()?, |c| {
        apply_set(c, "enabled", if on { "true" } else { "false" })
    })?;
    outln!("claude-focus is {}", if on { "on" } else { "off" });
    Ok(())
}

/// Make the config from the commented template, unless there is one.
pub fn create() -> Result<()> {
    let path = config_path()?;
    if read_text(&resolve_symlinks(&path)?)?.is_some() {
        outln!("    Config already exists, skipping");
        return Ok(());
    }
    update(&path, |template| Ok(template.to_string()))?;
    outln!("    Created {}", path.display());
    Ok(())
}

/// What `config get` tells. As JSON it is what the UI reads.
#[derive(Debug, Serialize)]
struct Report {
    api: u32,
    version: &'static str,
    path: String,
    /// The files to watch for changes: the link and its target, if symlinked.
    watch_paths: Vec<String>,
    exists: bool,
    /// Why `config` may be showing defaults. Writes will fail until it's fixed
    /// by hand.
    error: Option<String>,
    /// What the file has that alerts don't use, and what they do instead.
    warnings: Vec<String>,
    /// Where the debug log is, if it's on. `None` without a home folder.
    debug_log_path: Option<String>,
    /// Always there (defaults when the file is missing or broken), so the UI
    /// can render.
    config: Config,
    /// What a type has without settings of its own in `config`.
    type_defaults: BTreeMap<&'static str, TypeDefaults>,
}

#[derive(Debug, Serialize)]
struct TypeDefaults {
    urgency: Urgency,
    title: &'static str,
}

impl Report {
    /// The report on `path`, whose `target` holds `contents` (`None` when it
    /// doesn't exist).
    fn new(path: &Path, target: &Path, contents: Result<Option<String>>) -> Self {
        let exists = !matches!(contents, Ok(None));
        let parsed = contents.and_then(|c| {
            c.as_deref()
                .map_or_else(|| Ok(Config::default()), Config::parse)
        });
        let (config, error) = match parsed {
            Ok(config) => (config, None),
            Err(e) => (Config::default(), Some(format!("{e:#}"))),
        };
        let mut watch_paths = vec![path.display().to_string()];
        if target != path {
            watch_paths.push(target.display().to_string());
        }
        Self {
            api: API_VERSION,
            version: env!("CARGO_PKG_VERSION"),
            path: path.display().to_string(),
            watch_paths,
            exists,
            error,
            warnings: config.problems.clone(),
            debug_log_path: debug_log::path().map(|p| p.display().to_string()),
            config,
            type_defaults: NotificationType::CONFIGURABLE
                .iter()
                .map(|notification_type| {
                    let Banner { title, urgency, .. } = notification_type.banner();
                    (notification_type.name(), TypeDefaults { urgency, title })
                })
                .collect(),
        }
    }
}

/// The report as text, for `claude-focus config`.
impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "# {}", self.path)?;
        if !self.exists {
            write!(f, "\n# (file not created yet — showing defaults)")?;
        }
        if let Some(e) = &self.error {
            write!(f, "\n# invalid config, showing defaults: {e}")?;
        }
        for w in &self.warnings {
            write!(f, "\n# warning: {w}")?;
        }
        // Serialized, so a new setting shows up here by being in `KEYS`.
        let config = serde_json::to_value(&self.config).map_err(|_| fmt::Error)?;
        for key in KEYS {
            match &config[key] {
                serde_json::Value::Null => write!(f, "\n{key} = (unset)")?,
                value => write!(f, "\n{key} = {value}")?,
            }
        }
        for (name, own) in config["notify"].as_object().into_iter().flatten() {
            for (setting, value) in own.as_object().into_iter().flatten() {
                write!(f, "\nnotify.{name}.{setting} = {value}")?;
            }
        }
        Ok(())
    }
}

/// Read → transform → validate → atomic write. A missing file starts from the
/// commented template.
fn update(path: &Path, f: impl FnOnce(&str) -> Result<String>) -> Result<()> {
    // A symlinked config (dotfile managers) must stay a symlink: write to the
    // file it points at, not over the link — even if that file doesn't exist yet.
    let target = resolve_symlinks(path)?;
    let current = read_text(&target)?.unwrap_or_else(|| TEMPLATE.to_string());
    let next = f(&current)?;
    write_atomic(&target, &next).with_context(|| format!("can't write {}", target.display()))
}

/// Pure: return `contents` with `key` set from the user-supplied `value`.
fn apply_set(contents: &str, key: &str, value: &str) -> Result<String> {
    let mut doc = parse_doc(contents)?;
    if let Some((notification_type, setting)) = type_key(key)? {
        let new = type_value(setting, value)?;
        let own = own_table(&mut doc, &notification_type)?;
        set_preserving_decor(own, setting, new);
        return finish(&doc);
    }
    let new: Value = match key {
        "enabled" | "play_sound" | "waiting_list" | "waiting_details" | "check_for_updates"
        | "debug_log" => parse_bool(value)?.into(),
        "mode" => {
            Mode::deserialize(value.into_deserializer())
                .map_err(|e: serde::de::value::Error| anyhow!("invalid mode: {e}"))?;
            value.into()
        }
        "notify_types" => parse_list(value, |t| {
            ensure!(
                NotificationType::CONFIGURABLE.contains(&t.into()),
                NotificationType::unknown_error(t)
            );
            Ok(())
        })?,
        "extra_terminals" => parse_list(value, |name| {
            ensure!(
                can_be_process_name(name),
                "leave out the folder of {name:?}"
            );
            Ok(())
        })?,
        "notification_timeout_ms" => parse_ms("timeout", value, MAX_TIMEOUT_MS)?.into(),
        "alert_delay_ms" => parse_ms("delay", value, MAX_ALERT_DELAY_MS)?.into(),
        "alert_interval_ms" => parse_ms("interval", value, MAX_ALERT_INTERVAL_MS)?.into(),
        "border_width" => {
            let width: Option<u8> = value.trim().parse().ok();
            let width = width.filter(|n| *n <= MAX_WIDTH).with_context(|| {
                format!("invalid width {value:?}: expected pixels, from 0 to {MAX_WIDTH}")
            })?;
            i64::from(width).into()
        }
        "border_color" => {
            let color: Color = value
                .parse()
                .map_err(|e| anyhow!("invalid color: {e}, e.g. \"#ff8800\""))?;
            color.to_string().into()
        }
        "sound_file" => {
            ensure!(
                !value.trim().is_empty(),
                "sound_file can't be empty (use `config unset sound_file` for the default)"
            );
            value.into()
        }
        "quiet_hours" => {
            let v = value.trim();
            v.parse::<QuietHours>()
                .map_err(|e| anyhow!("invalid quiet_hours: {e}, e.g. \"22:00-08:00\""))?;
            v.into()
        }
        _ => bail!(unknown_key(key)),
    };
    set_preserving_decor(doc.as_table_mut(), key, new);
    finish(&doc)
}

/// What is between the commas in `value`, each once. `check` is for each of them.
fn parse_list(value: &str, check: impl Fn(&str) -> Result<()>) -> Result<Value> {
    let mut list: Vec<&str> = Vec::new();
    for item in value.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        check(item)?;
        if !list.contains(&item) {
            list.push(item);
        }
    }
    Ok(list.into_iter().collect())
}

/// A number of milliseconds from 0 to `max`; `what` names it in the error.
fn parse_ms(what: &str, value: &str, max: u32) -> Result<i64> {
    let n: u32 = value
        .trim()
        .parse()
        .map_err(|_| anyhow!("invalid {what} {value:?}: expected milliseconds"))?;
    ensure!(n <= max, "{what} {n} ms is too long (max {max})");
    Ok(n.into())
}

/// Pure: return `contents` with `key` removed (so its default applies).
fn apply_unset(contents: &str, key: &str) -> Result<String> {
    /// Stands in for the value, to find its line by.
    const REMOVED: &str = "claude-focus config unset: this line goes";
    let mut doc = parse_doc(contents)?;
    let own = type_key(key)?;
    ensure!(own.is_some() || KEYS.contains(&key), unknown_key(key));
    // The tables that `key` is in, one in the other.
    let mut path = Vec::new();
    if let Some((notification_type, _)) = &own {
        path = vec!["notify", notification_type.name()];
    }
    let key = own.as_ref().map_or(key, |(_, setting)| setting);

    let mut table: &mut dyn TableLike = doc.as_table_mut();
    let mut is_inline = false;
    for name in path {
        let item = table.get_mut(name);
        is_inline |= item.as_ref().is_some_and(|i| i.is_inline_table());
        match item.and_then(Item::as_table_like_mut) {
            Some(inner) => table = inner,
            None => return finish(&parse_doc(contents)?), // already unset
        }
    }
    if !table.contains_key(key) {
        return finish(&doc);
    }
    if is_inline {
        table.remove(key);
        return finish(&doc);
    }
    // Comments above a key belong to it, and would vanish with it. So remove no
    // more than its line.
    set_value(table, key, REMOVED.into());
    let kept: String = doc
        .to_string()
        .split_inclusive('\n')
        .filter(|line| !line.contains(REMOVED))
        .collect();
    let mut doc = parse_doc(&kept)?;
    if let Some((notification_type, _)) = own {
        remove_if_empty(&mut doc, &notification_type);
    }
    finish(&doc)
}

/// Remove the `[notify.<type>]` line if nothing is left below it, unless it has
/// a comment.
fn remove_if_empty(doc: &mut DocumentMut, notification_type: &NotificationType) {
    let name = notification_type.name();
    let Some(types) = doc.get_mut("notify").and_then(Item::as_table_like_mut) else {
        return;
    };
    let is_spare = types.get(name).and_then(Item::as_table).is_some_and(|own| {
        let decor = own.decor();
        let is_blank = |raw: Option<&RawString>| {
            raw.is_none_or(|raw| raw.as_str().is_some_and(|text| text.trim().is_empty()))
        };
        own.is_empty() && is_blank(decor.prefix()) && is_blank(decor.suffix())
    });
    if is_spare {
        types.remove(name);
    }
}

/// The type and the setting in a `key` for one type, `notify.<type>.<setting>`.
/// `None` for any other key.
fn type_key(key: &str) -> Result<Option<(NotificationType, &str)>> {
    let Some(rest) = key.strip_prefix("notify.") else {
        return Ok(None);
    };
    let (name, setting) = rest.split_once('.').unwrap_or((rest, ""));
    let notification_type = name.into();
    ensure!(
        NotificationType::CONFIGURABLE.contains(&notification_type),
        NotificationType::unknown_error(name)
    );
    ensure!(
        TYPE_KEYS.contains(&setting),
        "unknown setting {setting:?} for {name}: expected one of {}",
        TYPE_KEYS.join(", ")
    );
    Ok(Some((notification_type, setting)))
}

/// The table with a type's own settings, made if it isn't there.
fn own_table<'a>(
    doc: &'a mut DocumentMut,
    notification_type: &NotificationType,
) -> Result<&'a mut dyn TableLike> {
    let types = doc.entry("notify").or_insert_with(|| {
        let mut types = Table::new();
        types.set_implicit(true); // no line with only `[notify]`
        Item::Table(types)
    });
    let is_inline = types.is_inline_table();
    types
        .as_table_like_mut()
        .context("notify isn't a table")?
        .entry(notification_type.name())
        .or_insert_with(|| {
            if is_inline {
                toml_edit::value(InlineTable::new())
            } else {
                Item::Table(Table::new())
            }
        })
        .as_table_like_mut()
        .with_context(|| format!("notify.{notification_type} isn't a table"))
}

/// The value for the `setting` of a type, one of `TYPE_KEYS`.
fn type_value(setting: &str, value: &str) -> Result<Value> {
    Ok(match setting {
        "urgency" => {
            Urgency::deserialize(value.into_deserializer())
                .map_err(|e: serde::de::value::Error| anyhow!("invalid urgency: {e}"))?;
            value.into()
        }
        "ignore_dnd" => parse_bool(value)?.into(),
        _ => {
            ensure!(
                !value.trim().is_empty(),
                "{setting} can't be empty (use `config unset` for the default)"
            );
            value.into()
        }
    })
}

/// Why the setting that was just changed does nothing yet, if it's for one type.
fn why_no_effect(config: &Config, key: &str) -> Option<String> {
    let (notification_type, setting) = type_key(key).ok()??;
    if !config.alerts_for(&notification_type) {
        return Some(format!(
            "{notification_type} isn't in notify_types, so it doesn't alert"
        ));
    }
    let own = config.notify.get(&notification_type)?;
    match setting {
        "sound" if !config.play_sound => Some("play_sound is off, so there is no sound".into()),
        "ignore_dnd" if own.ignore_dnd? && !config.ignores_dnd(&notification_type) => Some(
            "this needs urgency \"critical\": GNOME shows no other banners during Do Not Disturb"
                .into(),
        ),
        _ => None,
    }
}

fn parse_doc(contents: &str) -> Result<DocumentMut> {
    contents.parse::<DocumentMut>().map_err(|e| {
        anyhow!(
            "the config file has a syntax error; fix it by hand first (nothing was changed):\n{}",
            describe_toml_error(e.message(), &e.to_string())
        )
    })
}

/// Validate the edited document against the real `Config` before it is
/// written, so `set` can never produce a file the hook would reject.
fn finish(doc: &DocumentMut) -> Result<String> {
    let out = doc.to_string();
    Config::parse(&out).map_err(|e| {
        anyhow!("the config file has another invalid value; fix it by hand first (nothing was changed):\n{e}")
    })?;
    Ok(out)
}

/// Replace a value but keep the comment/whitespace around it.
fn set_preserving_decor(table: &mut dyn TableLike, key: &str, mut new: Value) {
    if let Some(old) = table.get(key).and_then(Item::as_value) {
        *new.decor_mut() = old.decor().clone();
    } else {
        new.decor_mut().set_prefix(" ");
    }
    set_value(table, key, new);
}

/// Unlike `insert`, this keeps the comments above the key.
fn set_value(table: &mut dyn TableLike, key: &str, value: Value) {
    *table.entry(key).or_insert(Item::None) = Item::Value(value);
}

pub fn parse_bool(v: &str) -> Result<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "true" | "on" | "yes" | "1" => Ok(true),
        "false" | "off" | "no" | "0" => Ok(false),
        _ => bail!("invalid value {v:?}: expected true or false"),
    }
}

fn unknown_key(key: &str) -> String {
    format!(
        "unknown key {key:?}: expected one of {}, or notify.<type>.<key>",
        KEYS.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::border::MAX_DURATION_MS;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(ToString::to_string).collect()
    }

    fn cfg(contents: &str) -> Config {
        toml::from_str(contents).expect("valid config")
    }

    #[test]
    fn a_syntax_error_in_the_file_says_why() {
        for result in [
            apply_set("mode =", "enabled", "true"),
            apply_unset("mode =", "enabled"),
        ] {
            let e = result.unwrap_err().to_string();
            assert!(e.contains("nothing was changed"), "{e}");
            assert!(e.contains("line 1, column 7: string values must"), "{e}");
        }
    }

    #[test]
    fn parse_subcommands() {
        assert_eq!(parse(&s(&[])).unwrap(), ConfigCmd::Get { json: false });
        assert_eq!(
            parse(&s(&["get", "--json"])).unwrap(),
            ConfigCmd::Get { json: true }
        );
        assert_eq!(
            parse(&s(&["set", "mode", "both"])).unwrap(),
            ConfigCmd::Set {
                key: "mode".into(),
                value: "both".into()
            }
        );
        assert_eq!(
            parse(&s(&["unset", "quiet_hours"])).unwrap(),
            ConfigCmd::Unset {
                key: "quiet_hours".into()
            }
        );
        assert_eq!(parse(&s(&["path"])).unwrap(), ConfigCmd::Path);
        assert!(parse(&s(&["set", "mode"])).is_err());
        assert!(parse(&s(&["frobnicate"])).is_err());
    }

    #[test]
    fn set_preserves_comments_and_other_keys() {
        let out = apply_set(TEMPLATE, "mode", "notify-only").unwrap();
        assert!(out.contains("# Mode: \"both\", \"focus-only\", \"notify-only\""));
        assert!(out.contains("# quiet_hours = \"22:00-08:00\""));
        assert_eq!(cfg(&out).mode, Mode::NotifyOnly);
        assert_eq!(cfg(&out).notification_timeout_ms, 5000);
    }

    #[test]
    fn set_keeps_trailing_comment_on_the_line() {
        let out = apply_set("play_sound = false # beep?\n", "play_sound", "true").unwrap();
        assert_eq!(out, "play_sound = true # beep?\n");
    }

    #[test]
    fn enabled_appended_to_old_config_without_it() {
        let out = apply_set("mode = \"both\"\n", "enabled", "off").unwrap();
        assert!(!cfg(&out).enabled);
        assert!(out.starts_with("mode = \"both\"\n"));
    }

    #[test]
    fn bools_accept_on_off_words() {
        assert!(cfg(&apply_set("", "enabled", "on").unwrap()).enabled);
        assert!(!cfg(&apply_set("", "enabled", "0").unwrap()).enabled);
        assert!(apply_set("", "enabled", "maybe").is_err());
    }

    #[test]
    fn mode_rejects_unknown() {
        for bad in ["loud", "Both", ""] {
            let e = apply_set("", "mode", bad).unwrap_err().to_string();
            assert!(
                e.starts_with(&format!("invalid mode: unknown variant `{bad}`")),
                "{e}"
            );
            assert!(e.contains("`focus-only`"), "{e}"); // says what is valid
        }
        for mode in ["both", "focus-only", "notify-only"] {
            assert!(apply_set("", "mode", mode).is_ok(), "{mode}");
        }
    }

    #[test]
    fn notify_types_from_comma_list_validated_and_deduped() {
        let out = apply_set(
            "",
            "notify_types",
            "idle_prompt, permission_prompt,idle_prompt",
        )
        .unwrap();
        assert_eq!(
            cfg(&out).notify_types,
            [
                NotificationType::IdlePrompt,
                NotificationType::PermissionPrompt
            ]
        );
        // The second is a type we know, but not one to choose.
        for bad in ["typo", "elicitation_complete"] {
            let e = apply_set("", "notify_types", &format!("idle_prompt,{bad}")).unwrap_err();
            assert_eq!(
                e.to_string(),
                format!("unknown notification type {bad:?}: expected any of permission_prompt, idle_prompt, elicitation_dialog, auth_success")
            );
        }
        // Empty list is allowed: "alert for nothing".
        assert!(cfg(&apply_set("", "notify_types", "").unwrap())
            .notify_types
            .is_empty());
    }

    #[test]
    fn extra_terminals_are_names_of_programs() {
        let set = |value: &str| apply_set("", "extra_terminals", value);
        let out = set("code, my terminal,code").unwrap();
        assert_eq!(out, "extra_terminals = [\"code\", \"my terminal\"]\n");
        assert_eq!(cfg(&out).extra_terminals, ["code", "my terminal"]);
        assert_eq!(set("").unwrap(), "extra_terminals = []\n");
        assert_eq!(
            set("code,/usr/bin/rio").unwrap_err().to_string(),
            "leave out the folder of \"/usr/bin/rio\""
        );
    }

    #[test]
    fn timeout_bounds() {
        assert_eq!(
            cfg(&apply_set("", "notification_timeout_ms", "8000").unwrap()).notification_timeout_ms,
            8000
        );
        assert!(apply_set("", "notification_timeout_ms", "-1").is_err());
        assert!(apply_set("", "notification_timeout_ms", "999999999").is_err());
    }

    #[test]
    fn alert_delay_bounds() {
        let delay = |v| apply_set("", "alert_delay_ms", v).map(|c| cfg(&c).alert_delay_ms);
        assert_eq!(delay("0").unwrap(), 0);
        assert_eq!(delay("2500").unwrap(), 2500);
        assert!(delay("1.5").is_err());
        assert!(delay("60001").is_err());
        // Configs written before this key existed get the default.
        assert_eq!(cfg("mode = \"both\"\n").alert_delay_ms, 1000);
    }

    #[test]
    fn alert_interval_bounds() {
        let interval = |v| apply_set("", "alert_interval_ms", v).map(|c| cfg(&c).alert_interval_ms);
        assert_eq!(interval("0").unwrap(), 0);
        assert_eq!(interval("600000").unwrap(), 600_000);
        assert!(interval("600001").is_err());
        assert_eq!(cfg("mode = \"both\"\n").alert_interval_ms, 10_000);
    }

    #[test]
    fn the_border_is_checked() {
        let width = |v| apply_set("", "border_width", v).map(|c| cfg(&c).border_width);
        assert_eq!(width("0").unwrap(), 0);
        assert_eq!(width("50").unwrap(), 50);
        for bad in ["51", "300", "-1", "2.5", "wide"] {
            let error = width(bad).unwrap_err().to_string();
            assert!(error.ends_with("from 0 to 50"), "{error}");
        }
        let color = |v| apply_set("", "border_color", v);
        assert_eq!(
            color("FF8800").unwrap().trim(),
            "border_color = \"#ff8800\""
        );
        let error = color("orange").unwrap_err().to_string();
        assert!(error.contains("\"orange\" isn't \"#rrggbb\""), "{error}");
        // What the shell makes of `config set border_color #ff8800`.
        let error = parse(&s(&["set", "border_color"])).unwrap_err().to_string();
        assert!(error.contains("needs quotes"), "{error}");
    }

    #[test]
    fn quiet_hours_validated_and_unsettable() {
        let out = apply_set("", "quiet_hours", "22:00-08:00").unwrap();
        assert_eq!(cfg(&out).quiet_hours.as_deref(), Some("22:00-08:00"));
        for bad in ["late", "+9:5-+1:1"] {
            assert!(apply_set("", "quiet_hours", bad).is_err(), "{bad}");
        }
        let cleared = apply_unset(&out, "quiet_hours").unwrap();
        assert_eq!(cfg(&cleared).quiet_hours, None);
    }

    #[test]
    fn unset_keeps_the_comments_above_the_key() {
        let out = apply_unset(TEMPLATE, "enabled").unwrap();
        assert!(out.contains("# Master switch."));
        assert!(!out.contains("enabled ="));
        let out = apply_unset(TEMPLATE, "mode").unwrap();
        assert!(out.contains("# Mode: \"both\""));
        // Last key: its comments move to the end of the file.
        let text = "mode = \"both\"\n# my notes\n# sound_file = \"/x.oga\"\nquiet_hours = \"22:00-08:00\"\n";
        let out = apply_unset(text, "quiet_hours").unwrap();
        assert!(out.contains("# my notes\n# sound_file = \"/x.oga\"\n"));
        assert!(!out.contains("quiet_hours ="));
        // Unsetting a key that isn't there changes nothing.
        assert_eq!(
            apply_unset("mode = \"both\"\n", "quiet_hours").unwrap(),
            "mode = \"both\"\n"
        );
    }

    #[test]
    fn unset_keeps_the_comments_when_a_table_follows() {
        let text = "mode = \"both\"\n\n# my notes\ndebug_log = true # on\n\n# loud\n[notify.idle_prompt]\n# why\ntitle = \"x\"\n# end\n";
        assert_eq!(
            apply_unset(text, "debug_log").unwrap(),
            text.replace("debug_log = true # on\n", "")
        );
        assert_eq!(
            apply_unset(text, "notify.idle_prompt.title").unwrap(),
            text.replace("title = \"x\"\n", "")
        );
        let list = "notify_types = [\n  \"idle_prompt\", # a\n]\n# b\nmode = \"both\"\n";
        let out = apply_unset(list, "notify_types").unwrap();
        assert_eq!(out, "# b\nmode = \"both\"\n");
    }

    /// The settings of `idle_prompt` as `config get` prints them.
    fn idle(contents: &str) -> String {
        let p = Path::new("/x");
        let report = Report::new(p, p, Ok(Some(contents.to_string()))).to_string();
        let own = report.lines().filter(|l| l.starts_with("notify.idle"));
        own.collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn a_type_has_settings_of_its_own() {
        let mut text = TEMPLATE.to_string();
        for (key, value) in [
            ("urgency", "critical"),
            ("title", "Your turn"),
            ("sound", "/x.oga"),
            ("ignore_dnd", "on"),
        ] {
            text = apply_set(&text, &format!("notify.idle_prompt.{key}"), value).unwrap();
        }
        assert!(
            text.contains(
                "\n\n[notify.idle_prompt]\nurgency = \"critical\"\ntitle = \"Your turn\"\nsound = \"/x.oga\"\nignore_dnd = true\n"
            ),
            "{text}"
        );
        assert_eq!(
            idle(&text),
            "notify.idle_prompt.urgency = \"critical\"\nnotify.idle_prompt.title = \"Your turn\"\nnotify.idle_prompt.sound = \"/x.oga\"\nnotify.idle_prompt.ignore_dnd = true"
        );
        // The settings for all types can still be changed.
        text = apply_unset(&text, "debug_log").unwrap();
        let config = cfg(&apply_set(&text, "debug_log", "true").unwrap());
        assert!(config.debug_log);
        assert_eq!(config.problems, [""; 0]);
    }

    #[test]
    fn unsetting_the_last_setting_of_a_type_removes_its_line() {
        let key = "notify.idle_prompt.title";
        for text in [
            "",
            TEMPLATE,
            "mode = \"both\"\n\n[notify.auth_success]\nurgency = \"low\"\n",
        ] {
            let set = apply_set(text, key, "x").unwrap();
            assert!(set.contains("[notify.idle_prompt]"), "{set}");
            assert_eq!(apply_unset(&set, key).unwrap(), text);
        }
        for text in [
            "# loud\n[notify.idle_prompt]\n",
            "[notify.idle_prompt] # a\n",
        ] {
            let set = apply_set(text, key, "x").unwrap();
            assert_eq!(apply_unset(&set, key).unwrap(), text);
        }
    }

    #[test]
    fn a_type_can_be_written_in_any_way_toml_allows() {
        for text in [
            "[notify.idle_prompt]\ntitle = \"x\"\n",
            "[notify]\nidle_prompt.title = \"x\"\n",
            "[notify]\nidle_prompt = { title = \"x\" }\n",
            "notify.idle_prompt.title = \"x\"\n",
            "notify = { idle_prompt = { title = \"x\" } }\n",
            "notify = { auth_success = { urgency = \"low\" } }\n",
        ] {
            let set = apply_set(text, "notify.idle_prompt.urgency", "low").unwrap();
            assert!(idle(&set).starts_with("notify.idle_prompt.urgency = \"low\""));
            let unset = apply_unset(&set, "notify.idle_prompt.urgency").unwrap();
            assert_eq!(idle(&unset), idle(text), "{unset}");
        }
        assert_eq!(apply_unset("", "notify.idle_prompt.title").unwrap(), "");
        assert!(apply_unset("mode = 1", "notify.idle_prompt.title").is_err());
    }

    #[test]
    fn settings_of_a_type_are_checked() {
        let error = |key: &str, value: &str| {
            let error = apply_set("", &format!("notify.{key}"), value).unwrap_err();
            error.to_string()
        };
        assert!(error("idle_prompt.urgency", "loud").contains("`critical`"));
        assert!(error("idle_prompt.title", " ").contains("title can't be empty"));
        assert!(error("idle_prompt.sound", "").contains("sound can't be empty"));
        assert!(error("idle_prompt.ignore_dnd", "maybe").contains("true or false"));
        assert!(error("idle_prompt.mode", "both").contains("expected one of urgency,"));
        assert!(error("idle_prompt", "x").contains("expected one of urgency,"));
        assert!(error("idle_promt.title", "x").contains("unknown notification type"));
        assert!(apply_unset("", "notify.idle_promt.title").is_err());
    }

    #[test]
    fn a_setting_that_does_nothing_yet_says_why() {
        let note = |contents: &str, key: &str| why_no_effect(&cfg(contents), key);
        let set = "[notify.idle_prompt]\nignore_dnd = true\n";
        let why = note(set, "notify.idle_prompt.ignore_dnd").unwrap();
        assert!(why.contains("urgency \"critical\""), "{why}");
        let critical = format!("{set}urgency = \"critical\"\n");
        assert_eq!(note(&critical, "notify.idle_prompt.ignore_dnd"), None);
        assert!(note(set, "notify.idle_prompt.sound").is_some());
        let ringing = format!("play_sound = true\n{set}");
        assert_eq!(note(&ringing, "notify.idle_prompt.sound"), None);
        assert!(note("", "notify.auth_success.title").is_some());
        assert_eq!(note("", "mode"), None);
    }

    #[test]
    fn unknown_key_rejected() {
        assert!(apply_set("", "colour", "red").is_err());
        assert!(apply_unset("", "colour").is_err());
    }

    #[test]
    fn syntax_error_refuses_to_write() {
        let err = apply_set("mode = \"both\"\n[ broken", "enabled", "false").unwrap_err();
        assert!(err.to_string().contains("nothing was changed"));
    }

    #[test]
    fn set_can_repair_a_bad_value_in_that_key() {
        // A wrong-typed value elsewhere blocks writes, but fixing the bad key itself works.
        assert!(apply_set("mode = \"loud\"\n", "enabled", "false").is_err());
        assert!(apply_set("mode = \"loud\"\n", "mode", "both").is_ok());
    }

    #[test]
    fn json_shape() {
        let p = Path::new("/x/config.toml");
        let get_json = |path, target, contents| {
            serde_json::to_value(Report::new(path, target, contents)).unwrap()
        };
        let ok = |c: &str| Ok(Some(c.to_string()));
        let v = get_json(p, p, ok("enabled = false\nquiet_hours = \"22:00-08:00\"\n"));
        assert_eq!(v["api"], API_VERSION);
        assert_eq!(v["exists"], true);
        assert!(v["error"].is_null());
        assert_eq!(v["config"]["enabled"], false);
        assert_eq!(v["config"]["mode"], "both");
        assert_eq!(v["config"]["quiet_hours"], "22:00-08:00");

        assert_eq!(v["watch_paths"], serde_json::json!(["/x/config.toml"]));
        // The settings window needs these for every type it has a row for.
        assert_eq!(v["config"]["notify"], serde_json::json!({}));
        assert_eq!(
            v["type_defaults"]["permission_prompt"],
            serde_json::json!({"urgency": "critical", "title": "Claude Code — Permission Required"})
        );
        assert_eq!(v["type_defaults"].as_object().unwrap().len(), 4);
        assert_eq!(v["warnings"], serde_json::json!([]));

        let missing = get_json(p, p, Ok(None));
        assert_eq!(missing["exists"], false);
        assert_eq!(missing["config"]["enabled"], true);
        assert!(missing["config"]["quiet_hours"].is_null());

        let broken = get_json(p, p, ok("[ nope"));
        let error = broken["error"].as_str().unwrap();
        assert!(error.contains("column 7: unclosed table"), "{error}");

        // Unreadable is an error, not "not created yet".
        let unreadable = get_json(p, p, Err(anyhow!("can't read: invalid UTF-8")));
        assert_eq!(unreadable["exists"], true);
        assert!(unreadable["error"].is_string());

        // A malformed window is reported as ignored, matching the hook.
        let bad_quiet = get_json(p, p, ok("quiet_hours = \"22:00–08:00\"\n"));
        assert!(bad_quiet["config"]["quiet_hours"].is_null());
        assert_eq!(bad_quiet["warnings"].as_array().unwrap().len(), 1);
        assert!(bad_quiet["error"].is_null());

        // Neither is a setting that we don't know, or a number that is too high.
        let other = get_json(
            p,
            p,
            ok("play_sounds = true\nnotification_timeout_ms = 4000000000\n"),
        );
        assert_eq!(other["config"]["notification_timeout_ms"], 600_000);
        assert_eq!(other["warnings"].as_array().unwrap().len(), 2);
        assert!(other["error"].is_null());

        // The same goes for a border that can't be.
        let bad_border = get_json(p, p, ok("border_width = 99\nborder_color = \"red\"\n"));
        assert_eq!(bad_border["config"]["border_width"], 50);
        assert_eq!(bad_border["config"]["border_color"], "#00ff41");
        assert_eq!(bad_border["warnings"].as_array().unwrap().len(), 2);

        // A misspelled type is kept in the list, but said to be unknown.
        let typo = get_json(p, p, ok("notify_types = [\"idle_promt\"]\n"));
        assert_eq!(
            typo["warnings"],
            serde_json::json!(["notify_types has an unknown notification type \"idle_promt\": expected any of permission_prompt, idle_prompt, elicitation_dialog, auth_success"])
        );
        assert_eq!(
            typo["config"]["notify_types"],
            serde_json::json!(["idle_promt"])
        );
        assert!(typo["error"].is_null());

        // In TOML, a setting below a table's line belongs to that table.
        let below = get_json(
            p,
            p,
            ok("[notify.idle_prompt]\ntitle = \"x\"\nmode = \"both\"\n[notify.typo]\n"),
        );
        let warnings = below["warnings"].as_array().unwrap();
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        let warning = warnings[0].as_str().unwrap();
        assert!(
            warning.contains("\"mode\" below [notify.idle_prompt]"),
            "{warning}"
        );
        assert_eq!(
            below["config"]["notify"],
            serde_json::json!({"idle_prompt": {"title": "x"}, "typo": {}})
        );

        let linked = get_json(p, Path::new("/dots/cf.toml"), Ok(None));
        assert_eq!(
            linked["watch_paths"],
            serde_json::json!(["/x/config.toml", "/dots/cf.toml"])
        );
    }

    const CLI_JS: &str = include_str!("../extension/cli.js");
    const CLI_OUTPUT_JS: &str = include_str!("../extension/cliOutput.js");
    const PREFS_JS: &str = include_str!("../extension/prefs.js");

    /// What each line of the JavaScript list `name` starts with: `['this', …],`.
    fn names_in<'a>(js: &'a str, name: &str) -> Vec<&'a str> {
        let (_, list) = js.split_once(&format!("const {name} = [\n")).expect(name);
        let (list, _) = list.split_once("\n];").expect("the end of the list");
        list.lines()
            .map(|line| {
                let line = line.trim().strip_prefix("['").expect(line);
                line.split_once('\'').expect(line).0
            })
            .collect()
    }

    /// The names of all variants of `T`, which serde gives for a wrong one:
    /// "unknown variant `?`, expected one of `both`, …".
    fn names_of<T: for<'de> Deserialize<'de> + fmt::Debug>() -> Vec<String> {
        let error = serde_json::from_str::<T>("\"?\"").unwrap_err().to_string();
        let quoted = error.split('`').skip(1).step_by(2);
        quoted.skip(1).map(ToString::to_string).collect()
    }

    #[test]
    fn the_settings_window_has_the_same_limits() {
        for row in [
            format!("'border_width', 1, [0, {MAX_WIDTH}, 1]"),
            // This one is only about the border there.
            format!(
                "'notification_timeout_ms', [1, {}, 1]",
                MAX_DURATION_MS / 1000
            ),
            format!(
                "'alert_interval_ms', [0, {}, 1]",
                MAX_ALERT_INTERVAL_MS / 1000
            ),
        ] {
            assert!(PREFS_JS.contains(&row), "no {row}");
        }
    }

    #[test]
    fn the_settings_window_has_the_same_choices() {
        let types = NotificationType::CONFIGURABLE.each_ref();
        let types = types.map(NotificationType::name);
        assert_eq!(names_in(CLI_JS, "TYPES"), types);
        assert_eq!(names_in(CLI_JS, "MODES"), names_of::<Mode>());
        assert_eq!(names_in(PREFS_JS, "URGENCIES"), names_of::<Urgency>());
    }

    #[test]
    fn the_settings_window_is_made_for_this_api() {
        let api = format!("export const REQUIRED_API = {API_VERSION};\n");
        assert!(CLI_OUTPUT_JS.contains(&api), "no {api:?}");
    }

    #[test]
    fn the_template_names_all_choices() {
        let after = |start| {
            let line = TEMPLATE.lines().find_map(|line| line.strip_prefix(start));
            let mut names: Vec<_> = line.expect(start).split(", ").collect();
            names.sort_unstable();
            names
        };
        let mut types = NotificationType::CONFIGURABLE.each_ref();
        types.sort_unstable_by_key(|t| t.name());
        assert_eq!(after("# Available: "), types.map(NotificationType::name));
        let modes = names_of::<Mode>().into_iter().map(|m| format!("{m:?}"));
        assert_eq!(after("# Mode: "), modes.collect::<Vec<_>>());
    }

    #[test]
    fn template_is_valid_and_enabled() {
        assert!(cfg(TEMPLATE).enabled);
    }

    #[test]
    fn the_example_in_the_template_works() {
        let (above, example) = TEMPLATE.split_once("\n# [notify.").unwrap();
        let example = format!("[notify.{}", example.replace("\n# ", "\n"));
        let config = cfg(&format!("{above}\n{example}"));
        assert_eq!(config.problems, [""; 0]);
        let own = serde_json::to_value(&config.notify).unwrap();
        let own = own["permission_prompt"].as_object().unwrap().keys();
        assert_eq!(own.collect::<Vec<_>>(), TYPE_KEYS);
    }

    #[test]
    fn the_template_and_the_readme_have_the_defaults() {
        const README: &str = include_str!("../README.md");
        let json = |config: &Config| serde_json::to_value(config).unwrap();
        let defaults = json(&Config::default());
        assert_eq!(json(&cfg(TEMPLATE)), defaults);
        assert!(README.contains(&format!("```toml\n{TEMPLATE}```\n")));
        // | `key` | values | default | description |
        for key in KEYS {
            let default = match &defaults[key] {
                serde_json::Value::Null => "unset".to_string(),
                value => format!("`{}`", value.to_string().replace(',', ", ")),
            };
            let row = README
                .lines()
                .find(|line| line.starts_with(&format!("| `{key}` |")))
                .unwrap_or_else(|| panic!("no row for {key}"));
            assert_eq!(row.split(" | ").nth(2), Some(default.as_str()), "{key}");
        }
    }
}
