//! `claude-focus config …`, `on` and `off`: the one place that writes the
//! config file. The GNOME Quick Settings toggle and the preferences window call
//! these instead of parsing TOML themselves, so there is a single parser and a
//! single validator.
//!
//! Writes go through `toml_edit` so the user's comments and layout survive, are
//! validated against the real `Config` before anything touches disk, and land
//! atomically (temp file + rename) so a hook firing mid-save never reads a
//! half-written file.

use crate::config::{self, Config, ALL_TYPES};
use std::path::Path;
use toml_edit::{DocumentMut, Item, Value};

/// Bumped whenever the JSON shape of `config get --json` or the meaning of a
/// `config set` key changes incompatibly. The UI refuses to drive a binary
/// whose `api` is lower than the one it was written for.
pub const API_VERSION: u32 = 1;

/// Seed for a config file that doesn't exist yet, so the first `set` writes the
/// commented template rather than a bare one-line file.
const TEMPLATE: &str = include_str!("../config/claude-focus.toml");

/// Keys `set`/`unset` accept, in display order.
pub const KEYS: [&str; 11] = [
    "enabled",
    "mode",
    "notify_types",
    "notification_timeout_ms",
    "alert_delay_ms",
    "play_sound",
    "sound_file",
    "quiet_hours",
    "waiting_list",
    "waiting_details",
    "check_for_updates",
];

const MODES: [&str; 3] = ["both", "focus-only", "notify-only"];
const MAX_TIMEOUT_MS: u32 = 600_000;
const MAX_ALERT_DELAY_MS: u32 = 60_000;

#[derive(Debug, PartialEq)]
pub enum ConfigCmd {
    Get { json: bool },
    Set { key: String, value: String },
    Unset { key: String },
    Path,
}

/// Parse the words after `config`. Err carries a usage message.
pub fn parse(args: &[String]) -> Result<ConfigCmd, String> {
    let rest: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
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
        _ => Err(usage()),
    }
}

pub fn usage() -> String {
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
pub fn run(cmd: ConfigCmd) -> Result<(), String> {
    let path = config::config_path();
    match cmd {
        ConfigCmd::Get { json } => {
            let target = resolve_symlinks(&path).unwrap_or_else(|_| path.clone());
            let v = get_json(&path, &target, &read_config(&target));
            if json {
                println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
            } else {
                print_human(&v);
            }
            Ok(())
        }
        ConfigCmd::Path => {
            println!("{}", path.display());
            Ok(())
        }
        ConfigCmd::Set { key, value } => {
            update(&path, |c| apply_set(c, &key, &value))?;
            println!("{key} updated");
            Ok(())
        }
        ConfigCmd::Unset { key } => {
            update(&path, |c| apply_unset(c, &key))?;
            println!("{key} reset to default");
            Ok(())
        }
    }
}

/// `on` / `off`.
pub fn set_enabled(on: bool) -> Result<(), String> {
    let path = config::config_path();
    update(&path, |c| {
        apply_set(c, "enabled", if on { "true" } else { "false" })
    })?;
    println!("claude-focus is {}", if on { "on" } else { "off" });
    Ok(())
}

/// Read the config: Ok(None) only when it doesn't exist. Any other failure
/// (permissions, a directory, invalid UTF-8) is an error the UI must show,
/// not "not created yet".
pub fn read_config(path: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(path) {
        Ok(c) => Ok(Some(c)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("can't read {}: {e}", path.display())),
    }
}

/// The JSON the UI reads. `config` is always present (defaults when the file
/// is missing or broken) so the UI can render; `error` says why it may be
/// showing defaults (writes will fail until it's fixed by hand); `warnings`
/// lists values the hook ignores but that a `set` can fix. `watch_paths` are
/// the files to watch for changes (the link and its target, if symlinked).
pub fn get_json(
    path: &Path,
    target: &Path,
    read: &Result<Option<String>, String>,
) -> serde_json::Value {
    let mut warnings: Vec<String> = Vec::new();
    let (mut cfg, error): (Config, Option<String>) = match read {
        Ok(None) => (Config::default(), None),
        Err(e) => (Config::default(), Some(e.clone())),
        Ok(Some(c)) => match toml::from_str(c) {
            Ok(cfg) => (cfg, None),
            Err(e) => (Config::default(), Some(e.to_string())),
        },
    };
    // The hook treats a malformed window as "never quiet"; report what it
    // actually does rather than echoing the bad string back.
    if let Some(q) = cfg.quiet_hours.as_deref() {
        if !crate::notify::valid_quiet_hours(q) {
            warnings.push(format!(
                "quiet_hours {q:?} isn't \"HH:MM-HH:MM\", so it is ignored"
            ));
            cfg.quiet_hours = None;
        }
    }
    let mut watch = vec![path.display().to_string()];
    if target != path {
        watch.push(target.display().to_string());
    }
    serde_json::json!({
        "api": API_VERSION,
        "version": env!("CARGO_PKG_VERSION"),
        "path": path.display().to_string(),
        "watch_paths": watch,
        "exists": !matches!(read, Ok(None)),
        "error": error,
        "warnings": warnings,
        "config": cfg,
    })
}

fn print_human(v: &serde_json::Value) {
    println!("# {}", v["path"].as_str().unwrap_or_default());
    if !v["exists"].as_bool().unwrap_or(false) {
        println!("# (file not created yet — showing defaults)");
    }
    if let Some(e) = v["error"].as_str() {
        println!("# invalid config, showing defaults: {e}");
    }
    for w in v["warnings"].as_array().into_iter().flatten() {
        println!("# warning: {}", w.as_str().unwrap_or_default());
    }
    for key in KEYS {
        match &v["config"][key] {
            serde_json::Value::Null => println!("{key} = (unset)"),
            other => println!("{key} = {other}"),
        }
    }
}

/// Read → transform → validate → atomic write. A missing file starts from the
/// commented template.
fn update(path: &Path, f: impl FnOnce(&str) -> Result<String, String>) -> Result<(), String> {
    // A symlinked config (dotfile managers) must stay a symlink: write to the
    // file it points at, not over the link — even if that file doesn't exist yet.
    let target = resolve_symlinks(path)?;
    let path = target.as_path();
    let current = read_config(path)?.unwrap_or_else(|| TEMPLATE.to_string());
    let next = f(&current)?;
    write_atomic(path, &next).map_err(|e| format!("can't write {}: {e}", path.display()))
}

/// Follow a chain of symlinks without requiring the final target to exist
/// (unlike `canonicalize`), so a dangling dotfiles link gets its target
/// created instead of being replaced by a regular file.
pub fn resolve_symlinks(path: &Path) -> Result<std::path::PathBuf, String> {
    let mut p = path.to_path_buf();
    for _ in 0..40 {
        match std::fs::symlink_metadata(&p) {
            Ok(m) if m.file_type().is_symlink() => {
                let t = std::fs::read_link(&p)
                    .map_err(|e| format!("can't read symlink {}: {e}", p.display()))?;
                p = if t.is_absolute() {
                    t
                } else {
                    p.parent().unwrap_or_else(|| Path::new("/")).join(t)
                };
            }
            _ => return Ok(p),
        }
    }
    Err(format!("too many levels of symlinks at {}", path.display()))
}

/// Pure: return `contents` with `key` set from the user-supplied `value`.
pub fn apply_set(contents: &str, key: &str, value: &str) -> Result<String, String> {
    let mut doc = parse_doc(contents)?;
    let new: Value = match key {
        "enabled" | "play_sound" | "waiting_list" | "waiting_details" | "check_for_updates" => {
            parse_bool(value)?.into()
        }
        "mode" => {
            if !MODES.contains(&value) {
                return Err(format!(
                    "invalid mode {value:?}: expected one of {}",
                    MODES.join(", ")
                ));
            }
            value.into()
        }
        "notify_types" => {
            let mut arr = toml_edit::Array::new();
            let mut seen: Vec<&str> = Vec::new();
            for t in value.split(',').map(str::trim).filter(|t| !t.is_empty()) {
                if !ALL_TYPES.contains(&t) {
                    return Err(format!(
                        "unknown notification type {t:?}: expected any of {}",
                        ALL_TYPES.join(", ")
                    ));
                }
                if !seen.contains(&t) {
                    seen.push(t);
                    arr.push(t);
                }
            }
            Value::Array(arr)
        }
        "notification_timeout_ms" => parse_ms("timeout", value, MAX_TIMEOUT_MS)?.into(),
        "alert_delay_ms" => parse_ms("delay", value, MAX_ALERT_DELAY_MS)?.into(),
        "sound_file" => {
            if value.trim().is_empty() {
                return Err(
                    "sound_file can't be empty (use `config unset sound_file` for the default)"
                        .into(),
                );
            }
            value.into()
        }
        "quiet_hours" => {
            let v = value.trim();
            if !crate::notify::valid_quiet_hours(v) {
                return Err(format!(
                    "invalid quiet_hours {value:?}: expected \"HH:MM-HH:MM\", e.g. \"22:00-08:00\""
                ));
            }
            v.into()
        }
        _ => return Err(unknown_key(key)),
    };
    set_preserving_decor(&mut doc, key, new);
    finish(doc)
}

/// A number of milliseconds from 0 to `max`; `what` names it in the error.
fn parse_ms(what: &str, value: &str, max: u32) -> Result<i64, String> {
    let n: u32 = value
        .trim()
        .parse()
        .map_err(|_| format!("invalid {what} {value:?}: expected milliseconds"))?;
    if n > max {
        return Err(format!("{what} {n} ms is too long (max {max})"));
    }
    Ok(n.into())
}

/// Pure: return `contents` with `key` removed (so its default applies).
pub fn apply_unset(contents: &str, key: &str) -> Result<String, String> {
    if !KEYS.contains(&key) {
        return Err(unknown_key(key));
    }
    let mut doc = parse_doc(contents)?;
    // Comments above a key live in that key's decor and would vanish with it;
    // hand them to the next key (or the end of the file) instead.
    let keys: Vec<String> = doc.as_table().iter().map(|(k, _)| k.to_string()).collect();
    let Some(pos) = keys.iter().position(|k| k == key) else {
        return finish(doc); // already unset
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
    finish(doc)
}

fn parse_doc(contents: &str) -> Result<DocumentMut, String> {
    contents.parse::<DocumentMut>().map_err(|e| {
        format!(
            "the config file has a syntax error; fix it by hand first (nothing was changed):\n{e}"
        )
    })
}

/// Validate the edited document against the real `Config` before it is
/// written, so `set` can never produce a file the hook would reject.
fn finish(doc: DocumentMut) -> Result<String, String> {
    let out = doc.to_string();
    toml::from_str::<Config>(&out).map_err(|e| {
        format!("the config file has another invalid value; fix it by hand first (nothing was changed):\n{e}")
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

fn parse_bool(v: &str) -> Result<bool, String> {
    match v.trim().to_ascii_lowercase().as_str() {
        "true" | "on" | "yes" | "1" => Ok(true),
        "false" | "off" | "no" | "0" => Ok(false),
        _ => Err(format!("invalid value {v:?}: expected true or false")),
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
        v.iter().map(|x| x.to_string()).collect()
    }

    fn cfg(contents: &str) -> Config {
        toml::from_str(contents).expect("valid config")
    }

    #[test]
    fn parse_subcommands() {
        assert_eq!(parse(&s(&[])), Ok(ConfigCmd::Get { json: false }));
        assert_eq!(
            parse(&s(&["get", "--json"])),
            Ok(ConfigCmd::Get { json: true })
        );
        assert_eq!(
            parse(&s(&["set", "mode", "both"])),
            Ok(ConfigCmd::Set {
                key: "mode".into(),
                value: "both".into()
            })
        );
        assert_eq!(
            parse(&s(&["unset", "quiet_hours"])),
            Ok(ConfigCmd::Unset {
                key: "quiet_hours".into()
            })
        );
        assert_eq!(parse(&s(&["path"])), Ok(ConfigCmd::Path));
        assert!(parse(&s(&["set", "mode"])).is_err());
        assert!(parse(&s(&["frobnicate"])).is_err());
    }

    #[test]
    fn set_preserves_comments_and_other_keys() {
        let out = apply_set(TEMPLATE, "mode", "notify-only").unwrap();
        assert!(out.contains("# Mode: \"both\", \"focus-only\", \"notify-only\""));
        assert!(out.contains("# quiet_hours = \"22:00-08:00\""));
        assert_eq!(cfg(&out).mode, crate::config::Mode::NotifyOnly);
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
        assert!(apply_set("", "mode", "loud").is_err());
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
            vec!["idle_prompt", "permission_prompt"]
        );
        assert!(apply_set("", "notify_types", "idle_prompt,typo").is_err());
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
        assert_eq!(delay("0"), Ok(0));
        assert_eq!(delay("2500"), Ok(2500));
        assert!(delay("1.5").is_err());
        assert!(delay("60001").is_err());
        // Configs written before this key existed get the default.
        assert_eq!(cfg("mode = \"both\"\n").alert_delay_ms, 1000);
    }

    #[test]
    fn quiet_hours_validated_and_unsettable() {
        let out = apply_set("", "quiet_hours", "22:00-08:00").unwrap();
        assert_eq!(cfg(&out).quiet_hours.as_deref(), Some("22:00-08:00"));
        assert!(apply_set("", "quiet_hours", "late").is_err());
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
        assert!(err.contains("nothing was changed"));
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
        let ok = |c: &str| Ok(Some(c.to_string()));
        let v = get_json(
            p,
            p,
            &ok("enabled = false\nquiet_hours = \"22:00-08:00\"\n"),
        );
        assert_eq!(v["api"], API_VERSION);
        assert_eq!(v["exists"], true);
        assert!(v["error"].is_null());
        assert_eq!(v["config"]["enabled"], false);
        assert_eq!(v["config"]["mode"], "both");
        assert_eq!(v["config"]["quiet_hours"], "22:00-08:00");

        assert_eq!(v["watch_paths"], serde_json::json!(["/x/config.toml"]));
        assert_eq!(v["warnings"], serde_json::json!([]));

        let missing = get_json(p, p, &Ok(None));
        assert_eq!(missing["exists"], false);
        assert_eq!(missing["config"]["enabled"], true);
        assert!(missing["config"]["quiet_hours"].is_null());

        let broken = get_json(p, p, &ok("[ nope"));
        assert!(broken["error"].is_string());

        // Unreadable is an error, not "not created yet".
        let unreadable = get_json(p, p, &Err("can't read: invalid UTF-8".into()));
        assert_eq!(unreadable["exists"], true);
        assert!(unreadable["error"].is_string());

        // A malformed window is reported as ignored, matching the hook.
        let bad_quiet = get_json(p, p, &ok("quiet_hours = \"22:00–08:00\"\n"));
        assert!(bad_quiet["config"]["quiet_hours"].is_null());
        assert_eq!(bad_quiet["warnings"].as_array().unwrap().len(), 1);
        assert!(bad_quiet["error"].is_null());

        let linked = get_json(p, Path::new("/dots/cf.toml"), &Ok(None));
        assert_eq!(
            linked["watch_paths"],
            serde_json::json!(["/x/config.toml", "/dots/cf.toml"])
        );
    }

    #[test]
    fn template_is_valid_and_enabled() {
        assert!(cfg(TEMPLATE).enabled);
    }
}
