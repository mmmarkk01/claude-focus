//! `claude-focus config …`, `on` and `off`: the one place that writes the
//! config file. The GNOME Quick Settings toggle and the preferences window call
//! these instead of parsing TOML themselves, so there is a single parser and a
//! single validator.
//!
//! Writes go through `toml_edit` so the user's comments and layout survive, are
//! validated against the real `Config` before anything touches disk, and land
//! atomically (temp file + rename) so a hook firing mid-save never reads a
//! half-written file.

use crate::config::{config_path, describe_toml_error, read_text, Config, Mode};
use crate::debug_log;
use crate::notification::NotificationType;
use crate::output::outln;
use crate::quiet_hours::QuietHours;
use anyhow::{anyhow, bail, ensure, Context, Result};
use serde::de::IntoDeserializer;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Path, PathBuf};
use toml_edit::{DocumentMut, Item, Value};

/// Bumped whenever the JSON shape of `config get --json` or the meaning of a
/// `config set` key changes incompatibly. The UI refuses to drive a binary
/// whose `api` is lower than the one it was written for.
pub const API_VERSION: u32 = 1;

/// Seed for a config file that doesn't exist yet, so the first `set` writes the
/// commented template rather than a bare one-line file.
const TEMPLATE: &str = include_str!("../config/claude-focus.toml");

/// Keys `set`/`unset` accept, in display order.
pub const KEYS: [&str; 13] = [
    "enabled",
    "mode",
    "notify_types",
    "notification_timeout_ms",
    "alert_delay_ms",
    "alert_interval_ms",
    "play_sound",
    "sound_file",
    "quiet_hours",
    "waiting_list",
    "waiting_details",
    "check_for_updates",
    "debug_log",
];

const MAX_TIMEOUT_MS: u32 = 600_000;
const MAX_ALERT_DELAY_MS: u32 = 60_000;
const MAX_ALERT_INTERVAL_MS: u32 = 600_000;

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
         keys: {}",
        KEYS.join(", ")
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
                // By way of a `Value`, which sorts the keys.
                outln!("{:#}", serde_json::to_value(&report)?);
            } else {
                outln!("{report}");
            }
        }
        ConfigCmd::Path => outln!("{}", path.display()),
        ConfigCmd::Set { key, value } => {
            update(&path, |c| apply_set(c, &key, &value))?;
            outln!("{key} updated");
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
    /// Values the hook ignores but that a `set` can fix.
    warnings: Vec<String>,
    /// Where the debug log is, if it's on. `None` without a home folder.
    debug_log_path: Option<String>,
    /// Always there (defaults when the file is missing or broken), so the UI
    /// can render.
    config: Config,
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
        let (mut config, error) = match parsed {
            Ok(config) => (config, None),
            Err(e) => (Config::default(), Some(format!("{e:#}"))),
        };
        let mut warnings: Vec<String> = config
            .notify_types_errors()
            .iter()
            .map(|e| format!("notify_types has an {e}"))
            .collect();
        // The hook treats a malformed window as "never quiet"; report what it
        // actually does rather than echoing the bad string back.
        if let Some(e) = config.quiet_hours_error() {
            warnings.push(format!("quiet_hours {e}, so it is ignored"));
            config.quiet_hours = None;
        }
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
            warnings,
            debug_log_path: debug_log::path().map(|p| p.display().to_string()),
            config,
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

/// Follow a chain of symlinks without requiring the final target to exist
/// (unlike `canonicalize`), so a dangling dotfiles link gets its target
/// created instead of being replaced by a regular file.
fn resolve_symlinks(path: &Path) -> Result<PathBuf> {
    let mut p = path.to_path_buf();
    for _ in 0..40 {
        match std::fs::symlink_metadata(&p) {
            Ok(m) if m.file_type().is_symlink() => {
                let t = std::fs::read_link(&p)
                    .with_context(|| format!("can't read symlink {}", p.display()))?;
                p = if t.is_absolute() {
                    t
                } else {
                    p.parent().unwrap_or_else(|| Path::new("/")).join(t)
                };
            }
            _ => return Ok(p),
        }
    }
    bail!("too many levels of symlinks at {}", path.display())
}

/// Pure: return `contents` with `key` set from the user-supplied `value`.
fn apply_set(contents: &str, key: &str, value: &str) -> Result<String> {
    let mut doc = parse_doc(contents)?;
    let new: Value = match key {
        "enabled" | "play_sound" | "waiting_list" | "waiting_details" | "check_for_updates"
        | "debug_log" => parse_bool(value)?.into(),
        "mode" => {
            Mode::deserialize(value.into_deserializer())
                .map_err(|e: serde::de::value::Error| anyhow!("invalid mode: {e}"))?;
            value.into()
        }
        "notify_types" => {
            let mut arr = toml_edit::Array::new();
            let mut seen: Vec<&str> = Vec::new();
            for t in value.split(',').map(str::trim).filter(|t| !t.is_empty()) {
                ensure!(
                    NotificationType::CONFIGURABLE.contains(&t.into()),
                    NotificationType::unknown_error(t)
                );
                if !seen.contains(&t) {
                    seen.push(t);
                    arr.push(t);
                }
            }
            Value::Array(arr)
        }
        "notification_timeout_ms" => parse_ms("timeout", value, MAX_TIMEOUT_MS)?.into(),
        "alert_delay_ms" => parse_ms("delay", value, MAX_ALERT_DELAY_MS)?.into(),
        "alert_interval_ms" => parse_ms("interval", value, MAX_ALERT_INTERVAL_MS)?.into(),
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
    set_preserving_decor(&mut doc, key, new);
    finish(&doc)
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
    ensure!(KEYS.contains(&key), unknown_key(key));
    let mut doc = parse_doc(contents)?;
    // Comments above a key live in that key's decor and would vanish with it;
    // hand them to the next key (or the end of the file) instead.
    let keys: Vec<String> = doc.as_table().iter().map(|(k, _)| k.to_string()).collect();
    let Some(pos) = keys.iter().position(|k| k == key) else {
        return finish(&doc); // already unset
    };
    let prefix = doc
        .as_table()
        .key(key)
        .and_then(|k| k.leaf_decor().prefix())
        .and_then(|r| r.as_str())
        .unwrap_or("")
        .to_string();
    doc.remove(key);
    if !prefix.trim().is_empty() {
        match keys.get(pos + 1) {
            Some(next) => {
                if let Some(mut k) = doc.as_table_mut().key_mut(next) {
                    let old = k
                        .leaf_decor()
                        .prefix()
                        .and_then(|r| r.as_str())
                        .unwrap_or("")
                        .to_string();
                    k.leaf_decor_mut().set_prefix(format!("{prefix}{old}"));
                }
            }
            None => {
                let old = doc.trailing().as_str().unwrap_or("").to_string();
                doc.set_trailing(format!("{prefix}{old}"));
            }
        }
    }
    finish(&doc)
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
fn set_preserving_decor(doc: &mut DocumentMut, key: &str, mut new: Value) {
    if let Some(old) = doc.get(key).and_then(Item::as_value) {
        *new.decor_mut() = old.decor().clone();
    } else {
        new.decor_mut().set_prefix(" ");
    }
    doc[key] = Item::Value(new);
}

pub fn parse_bool(v: &str) -> Result<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "true" | "on" | "yes" | "1" => Ok(true),
        "false" | "off" | "no" | "0" => Ok(false),
        _ => bail!("invalid value {v:?}: expected true or false"),
    }
}

fn unknown_key(key: &str) -> String {
    format!("unknown key {key:?}: expected one of {}", KEYS.join(", "))
}

/// Write via a temp file in the same directory + rename, preserving the
/// existing file's permissions.
fn write_atomic(path: &Path, contents: &str) -> std::io::Result<()> {
    use std::io::Write;
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".config.toml.{}.tmp", std::process::id()));
    let result = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(contents.as_bytes())?;
        f.sync_all()?;
        if let Ok(meta) = std::fs::metadata(path) {
            std::fs::set_permissions(&tmp, meta.permissions())?;
        }
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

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

        let linked = get_json(p, Path::new("/dots/cf.toml"), Ok(None));
        assert_eq!(
            linked["watch_paths"],
            serde_json::json!(["/x/config.toml", "/dots/cf.toml"])
        );
    }

    #[test]
    fn template_is_valid_and_enabled() {
        assert!(cfg(TEMPLATE).enabled);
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
