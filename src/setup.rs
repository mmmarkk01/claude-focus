//! `claude-focus setup`: what each user needs next to the installed files. A
//! package can't do that, as it's installed for everyone. `--remove` undoes it.

use crate::claude_settings;
use crate::config_cmd;
use crate::dirs;
use crate::doctor;
use crate::extension;
use crate::hooks_cmd::{self, HooksCmd};
use crate::installed::{self, Channel};
use crate::output::outln;
use crate::sessions;
use anyhow::{bail, ensure, Context, Result};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

const USAGE: &str = "usage:\n  \
    claude-focus setup            set claude-focus up for you: Claude Code's hooks, config, GNOME extension\n  \
    claude-focus setup --remove   undo that, before removing claude-focus";

#[derive(Debug, PartialEq, Eq)]
pub enum SetupCmd {
    Add,
    Remove,
}

pub fn parse(args: &[String]) -> Result<SetupCmd> {
    match args {
        [] => Ok(SetupCmd::Add),
        [flag] if flag == "--remove" => Ok(SetupCmd::Remove),
        _ => bail!(USAGE),
    }
}

pub fn run(cmd: &SetupCmd) -> Result<()> {
    ensure!(
        !with_sudo(),
        "run this as yourself, without sudo: it changes your own settings, not the system's"
    );
    let settings = claude_settings::path()?;
    let command = installed::hook_command().context("HOME isn't set")?;
    match cmd {
        SetupCmd::Add => {
            ensure!(
                Path::new(&command).exists(),
                "there is no {command} for Claude Code to run. Install claude-focus first, with scripts/install.sh or a package"
            );
            outln!("==> Config...");
            config_cmd::create()?;
            outln!("==> Merging hooks into Claude Code settings...");
            hooks_cmd::run(&HooksCmd::install(settings, command))?;
            outln!("==> Enabling GNOME Shell extension...");
            extension::enable();
            outln!("\n==> Checking (claude-focus doctor):");
            // It fails if something is left to do, such as the log-out after a
            // first install. This is done all the same.
            let _ = doctor::run(false);
        }
        SetupCmd::Remove => {
            // First, as in uninstall.sh: if this fails, everything stays.
            outln!("==> Removing hooks from Claude Code settings...");
            hooks_cmd::run(&HooksCmd::uninstall(settings, command))?;
            outln!("==> Disabling GNOME Shell extension...");
            extension::disable();
            outln!("==> Removing update-check cache, debug log and list of waiting sessions...");
            for dir in [dirs::cache(), dirs::state(), sessions::base_dir()] {
                // A relative one could be anywhere, such as in the source code.
                if let Some(dir) = dir.filter(|dir| dir.is_absolute()) {
                    let _ = std::fs::remove_dir_all(dir);
                }
            }
            outln!(
                "\nYour config is still there: see `claude-focus config`. To remove claude-focus itself: {}",
                how_to_uninstall(&Channel::detect())
            );
        }
    }
    Ok(())
}

/// With sudo, the files would be root's, in root's home or, worse, in the user's.
fn with_sudo() -> bool {
    let root = std::fs::metadata("/proc/self").is_ok_and(|us| us.uid() == 0);
    root && dirs::from_env("SUDO_USER").is_some()
}

fn how_to_uninstall(channel: &Channel) -> &'static str {
    match channel {
        Channel::Package(kind) => match kind.as_str() {
            "deb" => "sudo apt remove claude-focus",
            "rpm" => "sudo dnf remove claude-focus",
            "aur" => "sudo pacman -R claude-focus-bin",
            _ => "use the package manager that installed it",
        },
        Channel::Source | Channel::Release => "run uninstall.sh",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_remove_is_an_option() {
        let parse =
            |args: &[&str]| parse(&args.iter().map(ToString::to_string).collect::<Vec<_>>());
        assert_eq!(parse(&[]).unwrap(), SetupCmd::Add);
        assert_eq!(parse(&["--remove"]).unwrap(), SetupCmd::Remove);
        for wrong in [&["--help"][..], &["remove"], &["--remove", "x"]] {
            let usage = parse(wrong).unwrap_err().to_string();
            assert!(usage.contains("setup --remove"), "{usage}");
        }
    }
}
