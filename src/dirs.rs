//! Where the user's files are.

use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

/// The folder that the environment variable `name` holds. `None` when it's
/// unset or empty, which the XDG spec treats alike.
pub fn from_env(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// The user's home folder. `None` when `$HOME` doesn't say: guessing one would
/// mean reading and writing files that aren't the user's.
pub fn home() -> Option<PathBuf> {
    from_env("HOME")
}

/// Our folder for settings, `~/.config/claude-focus` by default.
pub fn config() -> Option<PathBuf> {
    ours(from_env("XDG_CONFIG_HOME"), home(), ".config")
}

/// Our folder for files that can be made again, `~/.cache/claude-focus` by
/// default.
pub fn cache() -> Option<PathBuf> {
    ours(from_env("XDG_CACHE_HOME"), home(), ".cache")
}

/// Our folder for logs, `~/.local/state/claude-focus` by default.
pub fn state() -> Option<PathBuf> {
    ours(from_env("XDG_STATE_HOME"), home(), ".local/state")
}

/// Where packages put their files, `/usr/share` among them. The first goes before
/// the others.
pub fn system_data() -> Vec<PathBuf> {
    let dirs = from_env("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    std::env::split_paths(&dirs).collect()
}

/// Make `dir`, and the folders above it that aren't there yet, for this user only.
pub fn create_private(dir: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

/// Our folder in `xdg`, or in the `default` folder of `home` without that.
fn ours(xdg: Option<PathBuf>, home: Option<PathBuf>, default: &str) -> Option<PathBuf> {
    let base = xdg.or_else(|| Some(home?.join(default)))?;
    Some(base.join("claude-focus"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xdg_folder_wins_over_home() {
        let found = ours(Some("/cfg".into()), Some("/home/u".into()), ".config");
        assert_eq!(found, Some("/cfg/claude-focus".into()));
        let found = ours(Some("/cfg".into()), None, ".config");
        assert_eq!(found, Some("/cfg/claude-focus".into()));
    }

    #[test]
    fn home_is_used_without_an_xdg_folder() {
        let found = ours(None, Some("/home/u".into()), ".config");
        assert_eq!(found, Some("/home/u/.config/claude-focus".into()));
    }

    #[test]
    fn without_either_there_is_no_folder() {
        assert_eq!(ours(None, None, ".config"), None);
    }
}
