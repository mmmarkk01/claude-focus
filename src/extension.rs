//! The GNOME Shell extension: where its files are, and switching it on and off.

use crate::dbus;
use crate::dirs;
use crate::doctor::has_extension_interface;
use crate::focus::on_path;
use crate::output::outln;
use crate::subprocess::output_within;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

pub const ID: &str = "focus-by-pid@claude.local";

const SCHEMA: &str = "org.gnome.shell";

/// How long GNOME gets to answer.
const LIMIT: Duration = Duration::from_secs(5);

/// The folder in the user's home, where install.sh puts it.
pub fn user_folder() -> Option<PathBuf> {
    Some(folder_in(&dirs::home()?.join(".local/share")))
}

fn folder_in(share: &Path) -> PathBuf {
    share.join("gnome-shell/extensions").join(ID)
}

/// Where the extension can be. GNOME Shell loads the first one that is there.
pub fn folders() -> impl Iterator<Item = PathBuf> {
    let system = dirs::system_data().into_iter();
    user_folder()
        .into_iter()
        .chain(system.map(|share| folder_in(&share)))
}

/// For install.sh too. Without GNOME there is nothing to do.
pub fn enable() {
    if !on_path("gnome-extensions") {
        outln!("    gnome-extensions not found, skip enabling");
    } else if gnome_extensions("enable") {
        wait_until_it_answers();
        outln!("    Enabled");
    } else if switch_in_settings(true).is_some() {
        outln!("    Enabled, from your next log-in");
    } else {
        outln!("    [warn] that didn't work. Log out/in, then: gnome-extensions enable {ID}");
    }
}

pub fn disable() {
    if !on_path("gnome-extensions") {
        outln!("    gnome-extensions not found, skipping");
    } else if gnome_extensions("disable") || switch_in_settings(false).is_some() {
        outln!("    Disabled");
    } else {
        outln!("    [warn] that didn't work. Do it yourself: gnome-extensions disable {ID}");
    }
}

/// The Shell takes a moment to load it. A `doctor` right after would ask for a
/// log-out.
fn wait_until_it_answers() {
    for _ in 0..20 {
        if dbus::introspect().is_none_or(|xml| has_extension_interface(&xml)) {
            return; // it's there, or there is no Shell that answers
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Whether it's on, and if it's off, whether that ends with the next log-in.
#[derive(Debug, PartialEq, Eq)]
pub enum State {
    On,
    OnAfterLogin,
    Off,
}

pub fn state() -> State {
    let lists_it = |args: &[&str]| {
        let mut cmd = Command::new("gnome-extensions");
        let out = output_within(cmd.arg("list").args(args), LIMIT);
        out.is_ok_and(|out| {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .any(|l| l == ID)
        })
    };
    let in_settings = || {
        let list = gsettings(&["get", SCHEMA, "enabled-extensions"])?;
        Some(with_us(&list, true)? == list)
    };
    if lists_it(&["--enabled"]) {
        State::On
    } else if !lists_it(&[]) && in_settings() == Some(true) && folders().any(|dir| dir.exists()) {
        State::OnAfterLogin
    } else {
        State::Off
    }
}

/// Fails for an extension that was installed after GNOME Shell started: the Shell
/// doesn't know it yet.
fn gnome_extensions(verb: &str) -> bool {
    let mut cmd = Command::new("gnome-extensions");
    let out = output_within(cmd.args([verb, ID]), LIMIT);
    out.is_ok_and(|out| out.status.success())
}

/// What the Shell does for `gnome-extensions`, for when it can't. The Shell reads
/// these settings when it starts. `None` if it didn't work.
fn switch_in_settings(on: bool) -> Option<()> {
    if on {
        // Extensions that the user switched off stay off, whatever the other says.
        change_setting("disabled-extensions", false)?;
    }
    change_setting("enabled-extensions", on)
}

fn change_setting(key: &str, listed: bool) -> Option<()> {
    let old = gsettings(&["get", SCHEMA, key])?;
    let new = with_us(&old, listed)?;
    if new != old {
        gsettings(&["set", SCHEMA, key, &new])?;
        // Without a session bus, `set` only warns that it changed nothing.
        let now = gsettings(&["get", SCHEMA, key])?;
        (with_us(&now, listed)? == now).then_some(())?;
    }
    Some(())
}

fn gsettings(args: &[&str]) -> Option<String> {
    let out = output_within(Command::new("gsettings").args(args), LIMIT).ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    out.status.success().then_some(text)
}

/// Pure: a list as `gsettings` prints it, with our extension in it or not. The
/// same text if that was so already, `None` if it isn't a list.
fn with_us(list: &str, listed: bool) -> Option<String> {
    let ours = format!("'{ID}'");
    // An empty one is `@as []`.
    let items = list.trim_start_matches("@as ").strip_prefix('[')?;
    let items = items.strip_suffix(']')?;
    let mut items: Vec<&str> = items.split(", ").filter(|item| !item.is_empty()).collect();
    if items.contains(&ours.as_str()) == listed {
        return Some(list.to_string());
    }
    if listed {
        items.push(&ours);
    } else {
        items.retain(|item| *item != ours);
    }
    Some(format!("[{}]", items.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_extension_goes_in_and_out_of_a_list_in_the_settings() {
        const OURS: &str = "['focus-by-pid@claude.local']";
        const OTHERS: &str = "['a@b', \"it's@c\"]";
        const ALL: &str = "['a@b', \"it's@c\", 'focus-by-pid@claude.local']";
        for (list, listed, expected) in [
            ("@as []", true, OURS),
            (OURS, false, "[]"),
            (OTHERS, true, ALL),
            (ALL, false, OTHERS),
            (ALL, true, ALL),
            (OTHERS, false, OTHERS),
            ("@as []", false, "@as []"),
        ] {
            assert_eq!(with_us(list, listed).as_deref(), Some(expected), "{list}");
        }
        assert_eq!(with_us("No such key", true), None);
    }
}
