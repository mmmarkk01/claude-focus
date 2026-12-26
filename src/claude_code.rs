//! Which version of Claude Code the user has.

use crate::dirs;
use crate::output::outln;
use crate::subprocess::output_within;
use semver::Version;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

/// Claude Code before this version ignores its whole settings file, every hook
/// and setting in it, when it sees a hook name it doesn't know. Found by running
/// releases from 2.0.30 up with our hooks: 2.1.100 breaks, 2.1.101 doesn't.
const KNOWS_TRACKING_HOOKS: Version = Version::new(2, 1, 101);

/// How long `claude --version` gets. It takes a second or so.
const LIMIT: Duration = Duration::from_secs(10);

/// Whether the hooks for the list of waiting sessions are safe to add. When we
/// can't tell, no: a missing list is better than broken settings. Tells the user
/// about a no.
pub fn knows_tracking_hooks() -> bool {
    let why = match version() {
        Some(version) if version >= KNOWS_TRACKING_HOOKS => return true,
        Some(version) => {
            format!("needs Claude Code {KNOWS_TRACKING_HOOKS} or newer, and you have {version}")
        }
        None => "isn't set up: can't tell your Claude Code version ('claude --version')".into(),
    };
    outln!("    [warn] the list of waiting sessions {why}.");
    outln!("           Alerts work. Later: claude-focus setup");
    false
}

/// What `claude --version` says. An update started from the settings window has
/// the desktop's `$PATH`, which can lack what the user's shell adds (nvm, say), so
/// try the native installer's location and then ask that shell.
fn version() -> Option<Version> {
    let ask = |mut cmd: Command| {
        let out = output_within(&mut cmd, LIMIT).ok()?;
        parse(&String::from_utf8_lossy(&out.stdout))
    };
    let claude = |program: &Path| {
        let mut cmd = Command::new(program);
        cmd.arg("--version");
        ask(cmd)
    };
    claude(Path::new("claude"))
        .or_else(|| claude(&dirs::home()?.join(".local/bin/claude")))
        .or_else(|| {
            // An interactive shell would otherwise take over the terminal.
            let mut cmd = Command::new("setsid");
            cmd.arg("-w")
                .arg(dirs::from_env("SHELL").unwrap_or_else(|| "bash".into()))
                .args(["-ic", "claude --version"]);
            ask(cmd)
        })
}

/// Pure: the version in `text`. The shell's startup files may print things too.
fn parse(text: &str) -> Option<Version> {
    text.lines().find_map(|line| {
        let (version, _) = line.split_once(" (Claude Code)")?;
        Version::parse(version).ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_version_between_other_output() {
        let version = |text| parse(text).map(|v| v.to_string());
        assert_eq!(version("2.1.101 (Claude Code)\n").unwrap(), "2.1.101");
        let motd = "9.9.9 is my motd\n2.1.200 (Claude Code)\n";
        assert_eq!(version(motd).unwrap(), "2.1.200");
        for other in ["", "command not found: claude", "9.9.9", "x (Claude Code)"] {
            assert_eq!(version(other), None, "{other}");
        }
    }
}
