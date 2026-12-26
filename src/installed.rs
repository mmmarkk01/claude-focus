//! Which claude-focus this is: from a package, from a release or built from
//! source. That decides where its files are and how it's updated.

use crate::dirs;
use crate::extension;
use std::path::{Path, PathBuf};

/// In the `share` folder of a package. Holds what kind of package it is: the
/// binary in it is the one from the release, so that can't tell.
const MARKER: &str = "claude-focus/channel";

/// How this claude-focus was installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Channel {
    Source,
    /// From a release's tarball, with its install.sh.
    Release,
    /// By a package manager: "deb", "rpm", "aur" or what another packager
    /// put in the marker.
    Package(String),
}

impl Channel {
    pub fn detect() -> Self {
        if let Some(kind) = our_prefix().and_then(|prefix| package_in(&prefix.join("share"))) {
            return Self::Package(kind);
        }
        match option_env!("CLAUDE_FOCUS_CHANNEL") {
            Some("release") => Self::Release,
            _ => Self::Source,
        }
    }

    /// The name in `update --check --json`, which the GNOME extension reads.
    pub fn name(&self) -> &str {
        match self {
            Self::Source => "source",
            Self::Release => "release",
            Self::Package(kind) => kind,
        }
    }
}

/// The folder that has the `bin` with this program: `/usr` for a package.
fn our_prefix() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.parent()?.parent()?.to_path_buf())
}

/// The kind of package whose files are in `share`, if there is one.
fn package_in(share: &Path) -> Option<String> {
    let kind = std::fs::read_to_string(share.join(MARKER)).ok()?;
    Some(kind.trim().to_string())
}

/// The binary that Claude Code's hooks should run: the package's if this is that,
/// otherwise the one that install.sh puts in the home folder. `None` without one.
pub fn hook_command() -> Option<String> {
    if matches!(Channel::detect(), Channel::Package(_)) {
        let binary = our_prefix()?.join("bin/claude-focus");
        return Some(binary.to_string_lossy().into_owned());
    }
    // Not `join`: it must be the text that install.sh makes of $HOME.
    Some(format!(
        "{}/.local/bin/claude-focus",
        dirs::home()?.display()
    ))
}

/// What install.sh put in the home folder while there is a package too. The Shell,
/// the extension and usually `$PATH` look there first, so an update of the package
/// does nothing.
pub fn in_the_way_of_a_package() -> Vec<PathBuf> {
    if !dirs::system_data().iter().any(|s| package_in(s).is_some()) {
        return Vec::new();
    }
    let binary = dirs::home().map(|home| home.join(".local/bin/claude-focus"));
    let both = binary.into_iter().chain(extension::user_folder());
    both.filter(|path| path.exists()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_builds_are_source_builds() {
        assert_eq!(Channel::detect(), Channel::Source);
    }

    #[test]
    fn a_channel_has_the_name_that_the_extension_reads() {
        assert_eq!(Channel::Source.name(), "source");
        assert_eq!(Channel::Release.name(), "release");
        assert_eq!(Channel::Package("deb".into()).name(), "deb");
    }
}
