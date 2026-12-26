//! `claude-focus update`: check GitHub Releases for a newer version and install
//! it. Uses the system's `curl`, `tar` and `sha256sum` (like the rest of
//! claude-focus shells out to notify-send) rather than bundling an HTTP
//! and TLS stack into the binary.
//!
//! Install = download the release tarball for this CPU and SHA256SUMS, verify
//! the checksum, unpack, and run the tarball's own `install.sh --bin --ext`,
//! then `install.sh --hooks` — the exact path a manual update takes, so there
//! is one installer.
//!
//! A claude-focus from a .deb or .rpm can't do that: only root can install those.
//! `--download` gets the new package, just as checked, for the user to install.

use crate::dirs;
use crate::installed::Channel;
use crate::output::outln;
use anyhow::{bail, ensure, Context, Result};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

const REPO: &str = "mmmarkk01/claude-focus";
/// How long a successful check is reused before asking GitHub again. The
/// unauthenticated API allows 60 requests/hour per IP; this keeps background
/// checks far below that.
const CACHE_TTL_SECS: u64 = 6 * 60 * 60;

#[derive(Debug, PartialEq, Eq)]
pub enum UpdateCmd {
    Check { json: bool, refresh: bool },
    Install { json: bool, force: bool },
    Download { json: bool, folder: PathBuf },
}

pub fn parse(args: &[String]) -> Result<UpdateCmd> {
    let mut check = false;
    let mut json = false;
    let mut refresh = false;
    let mut force = false;
    let mut download = None;
    let mut args = args.iter();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--download" => download = Some(args.next().context(USAGE)?),
            "--check" => check = true,
            "--json" => json = true,
            "--refresh" => refresh = true,
            "--force" => force = true,
            _ => bail!(USAGE),
        }
    }
    if let Some(folder) = download {
        ensure!(!(check || force || refresh), USAGE);
        let folder = folder.into();
        return Ok(UpdateCmd::Download { json, folder });
    }
    match (check, force, refresh) {
        (true, true, _) | (false, _, true) => bail!(USAGE),
        (true, false, _) => Ok(UpdateCmd::Check { json, refresh }),
        (false, _, false) => Ok(UpdateCmd::Install { json, force }),
    }
}

const USAGE: &str = "usage:\n  \
     claude-focus update --check [--refresh] [--json]   is a newer release out?\n  \
     claude-focus update [--force] [--json]             download and install it\n  \
     claude-focus update --download <folder> [--json]   only download the new .deb or .rpm";

/// Pure: how to get a newer version. The settings window shows it too, after "You
/// have 0.6.0, ".
fn how_to_update(channel: &Channel) -> String {
    let arch = std::env::consts::ARCH;
    match channel {
        Channel::Source => "built from source: update with git pull && make update".into(),
        Channel::Release => "update with claude-focus update".into(),
        Channel::Package(kind) => match kind.as_str() {
            // There is no repository with these, so apt and dnf don't find a new one.
            "deb" => format!("from the .deb package: update with claude-focus update --download . && sudo apt install ./claude-focus-{arch}.deb"),
            "rpm" => format!("from the .rpm package: update with sudo dnf install https://github.com/{REPO}/releases/latest/download/claude-focus-{arch}.rpm"),
            "aur" => "from the AUR: update claude-focus-bin the way you installed it".into(),
            _ => "from a package: update with the package manager that installed it".into(),
        },
    }
}

pub fn run(cmd: UpdateCmd) -> Result<()> {
    match cmd {
        UpdateCmd::Check { json, refresh } => {
            let result = check(refresh);
            if json {
                // The UI reads this; errors go in the JSON, exit 0.
                outln!("{:#}", check_json(&result));
            } else {
                outln!("{}", check_message(result?.as_ref()));
            }
        }
        UpdateCmd::Install { json, force } => {
            let result = install(force);
            if json {
                let v = match &result {
                    Ok(o) => serde_json::json!({
                        "updated": o.updated, "from": o.from, "to": o.to,
                        "relogin_needed": o.relogin_needed, "error": null,
                    }),
                    Err(e) => {
                        serde_json::json!({ "updated": false, "error": format!("{e:#}") })
                    }
                };
                outln!("{v:#}");
            }
            let o = result?;
            if json {
                return Ok(());
            }
            if !o.updated {
                outln!("claude-focus {} is already the latest release", o.from);
            } else if o.relogin_needed {
                outln!("Updated claude-focus {} → {}. Log out and back in to finish updating the GNOME extension.", o.from, o.to);
            } else {
                outln!("Updated claude-focus {} → {}.", o.from, o.to);
            }
        }
        UpdateCmd::Download { json, folder } => {
            let result = download_package(&folder);
            if json {
                let v = match &result {
                    Ok(o) => serde_json::json!({
                        "version": o.version, "install": o.install, "error": null,
                    }),
                    Err(e) => serde_json::json!({ "error": format!("{e:#}") }),
                };
                outln!("{v:#}");
            }
            let o = result?;
            if !json {
                outln!("Downloaded claude-focus {}. To install it:", o.version);
                outln!("{}", o.install);
            }
        }
    }
    Ok(())
}

// ---- Checking ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Latest {
    tag: String,
    version: Version,
    url: String,
    checked_at: u64,
}

fn api_url() -> String {
    std::env::var("CLAUDE_FOCUS_RELEASES_API")
        .unwrap_or_else(|_| format!("https://api.github.com/repos/{REPO}/releases/latest"))
}

fn download_base() -> String {
    std::env::var("CLAUDE_FOCUS_DOWNLOAD_BASE")
        .unwrap_or_else(|_| format!("https://github.com/{REPO}/releases/download"))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The last answer from GitHub, if it's recent enough to use again.
fn cached(path: &Path) -> Option<Latest> {
    // The file holds `null` when no release was published yet; ask again then.
    let latest: Option<Latest> = serde_json::from_str(&fs::read_to_string(path).ok()?).ok()?;
    latest.filter(|l| now().saturating_sub(l.checked_at) < CACHE_TTL_SECS)
}

/// The latest release; `None` when none is published yet. `refresh` asks GitHub
/// even if the last answer is recent.
fn check(refresh: bool) -> Result<Option<Latest>> {
    let cache = dirs::cache().map(|dir| dir.join("update-check.json"));
    if let Some(latest) = cache.as_deref().filter(|_| !refresh).and_then(cached) {
        return Ok(Some(latest));
    }
    let latest = fetch_latest()?;
    if let Some(path) = &cache {
        // Without a cache the next check asks GitHub again, which is fine.
        let _ = path.parent().map(fs::create_dir_all);
        let _ = fs::write(path, serde_json::to_string(&latest)?);
    }
    Ok(latest)
}

fn fetch_latest() -> Result<Option<Latest>> {
    let url = api_url();
    let out = curl()
        .args([
            "-sS",
            "-H",
            "Accept: application/vnd.github+json",
            "-w",
            "\n%{http_code}",
        ])
        .arg(&url)
        .output()
        .context("can't run curl (is it installed?)")?;
    ensure!(
        out.status.success(),
        "couldn't reach {url}: {}",
        stderr_of(&out)
    );
    let body = String::from_utf8_lossy(&out.stdout);
    let (json, code) = body.rsplit_once('\n').unwrap_or((&body, ""));
    match code.trim() {
        "404" => Ok(None),                              // no (non-prerelease) release yet
        "200" | "000" => parse_release(json).map(Some), // 000 = file:// (tests)
        other => bail!("{url} answered HTTP {other}"),
    }
}

/// Pure: GitHub's "latest release" JSON → Latest.
fn parse_release(json: &str) -> Result<Latest> {
    let v: serde_json::Value =
        serde_json::from_str(json).context("unexpected answer from GitHub")?;
    let tag = v["tag_name"]
        .as_str()
        .context("unexpected answer from GitHub: no tag_name")?;
    let version = tag.strip_prefix('v').unwrap_or(tag);
    Ok(Latest {
        version: Version::parse(version)
            .with_context(|| format!("latest release tag {tag:?} isn't a version"))?,
        tag: tag.to_string(),
        url: v["html_url"].as_str().unwrap_or_default().to_string(),
        checked_at: now(),
    })
}

fn check_json(result: &Result<Option<Latest>>) -> serde_json::Value {
    let (latest, error) = match result {
        Ok(l) => (l.as_ref(), None),
        Err(e) => (None, Some(format!("{e:#}"))),
    };
    let channel = Channel::detect();
    serde_json::json!({
        "current": CURRENT,
        "channel": channel.name(),
        "how_to_update": how_to_update(&channel),
        "latest": latest.map(|l| &l.version),
        "release_url": latest.map(|l| &l.url),
        "update_available": latest.is_some_and(|l| is_newer(&l.version, CURRENT)),
        "checked_at": latest.map(|l| l.checked_at),
        "error": error,
    })
}

fn check_message(latest: Option<&Latest>) -> String {
    match latest {
        None => format!("claude-focus {CURRENT}: no release has been published yet"),
        Some(l) if is_newer(&l.version, CURRENT) => format!(
            "Update available: {CURRENT} → {} ({})\n{}",
            l.version,
            how_to_update(&Channel::detect()),
            l.url
        ),
        Some(_) => format!("claude-focus {CURRENT} is up to date"),
    }
}

// ---- Versions -----------------------------------------------------------------

/// The version of this program.
const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// Whether `candidate` is a newer version than `current`, by the rules of
/// https://semver.org: a pre-release comes before its release, and what follows
/// a `+` doesn't count. Nothing is newer than something that isn't a version.
fn is_newer(candidate: &Version, current: &str) -> bool {
    Version::parse(current).is_ok_and(|current| candidate.cmp_precedence(&current).is_gt())
}

// ---- Installing ---------------------------------------------------------------

struct Installed {
    updated: bool,
    from: String,
    to: String,
    relogin_needed: bool,
}

/// A new, private folder for the download, removed when this is dropped. The
/// release's install.sh runs from it, so nobody else may write there.
struct WorkDir(PathBuf);

impl WorkDir {
    /// Make `path`, without what an earlier run left there. Fails if somebody
    /// else's folder is in the way.
    fn create(path: PathBuf) -> Result<Self> {
        // If this fails, so does making the folder, since that must be new.
        let _ = fs::remove_dir_all(&path);
        // $TMPDIR may name a folder that isn't there yet.
        path.parent()
            .map_or(Ok(()), fs::create_dir_all)
            .and_then(|()| fs::DirBuilder::new().mode(0o700).create(&path))
            .with_context(|| format!("can't create {}", path.display()))?;
        Ok(Self(path))
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// This CPU as the release files name it.
fn arch() -> Result<&'static str> {
    match std::env::consts::ARCH {
        arch @ ("x86_64" | "aarch64") => Ok(arch),
        other => bail!("no prebuilt release for this CPU ({other}); build from source"),
    }
}

fn install(force: bool) -> Result<Installed> {
    let channel = Channel::detect();
    match channel {
        Channel::Release => {}
        // Also with `force`: that would put a second copy in the home folder.
        Channel::Package(_) => bail!("this claude-focus is {}", how_to_update(&channel)),
        // Don't silently swap a developer's build for a release.
        Channel::Source => ensure!(
            force,
            "this claude-focus is {} (or `claude-focus update --force` to switch to the prebuilt release)",
            how_to_update(&channel)
        ),
    }
    let arch = arch()?;
    for tool in ["curl", "tar", "sha256sum"] {
        ensure!(runs(tool), "{tool} is needed to update but wasn't found");
    }
    let latest = check(true)?.context("no release has been published yet")?;
    if !is_newer(&latest.version, CURRENT) && !force {
        return Ok(Installed {
            updated: false,
            from: CURRENT.to_string(),
            to: CURRENT.to_string(),
            relogin_needed: false,
        });
    }

    let name = format!("claude-focus-update-{}", std::process::id());
    let dir = WorkDir::create(std::env::temp_dir().join(name))?;
    let relogin_needed = download_and_install(&dir.0, &latest, arch)?;
    Ok(Installed {
        updated: true,
        from: CURRENT.to_string(),
        to: latest.version.to_string(),
        relogin_needed,
    })
}

struct Downloaded {
    version: String,
    /// The command that installs it.
    install: String,
}

/// Put the latest .deb or .rpm in `folder`, over one that an earlier update left
/// there. A browser would keep that one, and give the new file another name.
fn download_package(folder: &Path) -> Result<Downloaded> {
    let channel = Channel::detect();
    let (kind, tool) = match &channel {
        Channel::Package(kind) if kind == "deb" => ("deb", "apt"),
        Channel::Package(kind) if kind == "rpm" => ("rpm", "dnf"),
        _ => bail!("this claude-focus is {}", how_to_update(&channel)),
    };
    let arch = arch()?;
    for tool in ["curl", "sha256sum"] {
        ensure!(runs(tool), "{tool} is needed to download but wasn't found");
    }
    // The command must work from any folder.
    let folder = fs::canonicalize(folder)
        .with_context(|| format!("can't save it in {}", folder.display()))?;
    let latest = check(true)?.context("no release has been published yet")?;
    ensure!(
        is_newer(&latest.version, CURRENT),
        "claude-focus {CURRENT} is already the latest release"
    );

    let name = format!("claude-focus-{arch}.{kind}");
    let work = format!(".claude-focus-download-{}", std::process::id());
    // In the same folder, so that the finished file appears there at once.
    let dir = WorkDir::create(folder.join(work))?;
    let file = folder.join(&name);
    fs::rename(download_checked(&dir.0, &latest, &name)?, &file)
        .with_context(|| format!("can't save {}", file.display()))?;
    Ok(Downloaded {
        version: latest.version.to_string(),
        install: format!(
            "sudo {tool} install {}",
            shell_word(&file.to_string_lossy())
        ),
    })
}

/// Pure: `text` as one word of a shell command.
fn shell_word(text: &str) -> String {
    let plain = |c: char| c.is_alphanumeric() || "/._-+".contains(c);
    if text.chars().all(plain) {
        text.to_string()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

/// Download the release's file `name` to `dir`, and check it against SHA256SUMS.
fn download_checked(dir: &Path, latest: &Latest, name: &str) -> Result<PathBuf> {
    let base = format!("{}/{}", download_base(), latest.tag);
    let file = dir.join(name);
    let sums = dir.join("SHA256SUMS");
    download(&format!("{base}/{name}"), &file)?;
    download(&format!("{base}/SHA256SUMS"), &sums)?;

    let sums = fs::read_to_string(&sums).context("can't read SHA256SUMS")?;
    let expected =
        expected_sum(&sums, name).with_context(|| format!("SHA256SUMS has no entry for {name}"))?;
    ensure!(
        sha256(&file)?.eq_ignore_ascii_case(expected),
        "checksum mismatch for {name}: refusing to install (download corrupted?)"
    );
    Ok(file)
}

/// Returns whether the installer asked for a log-out.
fn download_and_install(dir: &Path, latest: &Latest, arch: &str) -> Result<bool> {
    let name = format!("claude-focus-{arch}-linux.tar.gz");
    let tarball = download_checked(dir, latest, &name)?;

    let status = Command::new("tar")
        .arg("-xzf")
        .arg(&tarball)
        .arg("-C")
        .arg(dir)
        .status()
        .context("can't run tar")?;
    ensure!(status.success(), "couldn't unpack {name}");
    let root = dir.join("claude-focus");
    let shipped = fs::read_to_string(root.join("VERSION")).unwrap_or_default();
    ensure!(
        shipped.trim() == latest.version.to_string(),
        "release {} contains version {:?}; refusing to install",
        latest.tag,
        shipped.trim()
    );

    let installer = |flags: &[&str]| {
        Command::new("bash")
            .arg(root.join("install.sh"))
            .args(flags)
            .stdin(Stdio::null())
            .output()
            .context("can't run the release's install.sh")
    };
    let out = installer(&["--bin", "--ext"])?;
    let log = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    ensure!(
        out.status.success(),
        "the release's install.sh failed:\n{}",
        log.trim()
    );
    // The new version may need more Claude Code hooks. It's installed and works
    // without them, so a failure here (say, a broken settings.json) isn't one
    // of the update; doctor, which the UI runs next, reports the broken file or
    // the missing hooks.
    let _ = installer(&["--hooks"]);
    Ok(relogin_needed(&log))
}

/// Whether the installer that printed this asks for a log-out.
fn relogin_needed(log: &str) -> bool {
    let answer = log.lines().find_map(|l| l.strip_prefix("relogin_needed="));
    answer.map_or_else(
        // `--force` can install a release from before that line: 0.5.0 or older.
        || log.contains("Log out/in"),
        |answer| answer == "true",
    )
}

/// Pure: the hash for `name` in a `sha256sum` listing.
fn expected_sum<'a>(sums: &'a str, name: &str) -> Option<&'a str> {
    sums.lines().find_map(|l| {
        let (hash, file) = l.split_once(char::is_whitespace)?;
        (file.trim().trim_start_matches('*') == name).then_some(hash)
    })
}

fn curl() -> Command {
    let mut c = Command::new("curl");
    c.args(["--max-time", "120", "--location"]);
    c
}

fn download(url: &str, to: &Path) -> Result<()> {
    let out = curl()
        .args(["-fsS", "-o"])
        .arg(to)
        .arg(url)
        .output()
        .context("can't run curl")?;
    ensure!(
        out.status.success(),
        "download failed: {url}: {}",
        stderr_of(&out)
    );
    Ok(())
}

fn sha256(path: &Path) -> Result<String> {
    let out = Command::new("sha256sum")
        .arg(path)
        .output()
        .context("can't run sha256sum")?;
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .next()
        .map(str::to_string)
        .context("sha256sum gave no output")
}

fn stderr_of(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).trim().to_string()
}

fn runs(tool: &str) -> bool {
    Command::new(tool)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn the_installers_answer_counts_before_its_sentence() {
        let sentence = "    Log out/in to load the updated extension.\n";
        for (log, needed) in [
            ("==> Installing\nrelogin_needed=true\n", true),
            ("==> Installing\nrelogin_needed=false\n", false),
            // Releases up to 0.5.0 only have the sentence.
            (sentence, true),
            ("    Extension unchanged — nothing to reload.\n", false),
            ("", false),
        ] {
            assert_eq!(relogin_needed(log), needed, "{log:?}");
        }
        let both = format!("{sentence}relogin_needed=false\n");
        assert!(!relogin_needed(&both));
    }

    #[test]
    fn parse_args() {
        assert_eq!(
            parse(&s(&[])).unwrap(),
            UpdateCmd::Install {
                json: false,
                force: false
            }
        );
        assert_eq!(
            parse(&s(&["--force", "--json"])).unwrap(),
            UpdateCmd::Install {
                json: true,
                force: true
            }
        );
        assert_eq!(
            parse(&s(&["--check"])).unwrap(),
            UpdateCmd::Check {
                json: false,
                refresh: false
            }
        );
        assert_eq!(
            parse(&s(&["--check", "--refresh", "--json"])).unwrap(),
            UpdateCmd::Check {
                json: true,
                refresh: true
            }
        );
        assert!(parse(&s(&["--check", "--force"])).is_err());
        assert!(parse(&s(&["--refresh"])).is_err());
        assert_eq!(
            parse(&s(&["--download", "/a b", "--json"])).unwrap(),
            UpdateCmd::Download {
                json: true,
                folder: "/a b".into()
            }
        );
        assert!(parse(&s(&["--download"])).is_err());
        assert!(parse(&s(&["--download", ".", "--check"])).is_err());
        assert!(parse(&s(&["--nope"])).is_err());
    }

    #[test]
    fn newer_goes_by_semver_precedence() {
        let is_newer =
            |candidate: &str, current| is_newer(&Version::parse(candidate).unwrap(), current);
        assert!(is_newer("0.3.0", "0.2.0"));
        assert!(is_newer("1.0.0", "0.99.99"));
        assert!(is_newer("0.2.10", "0.2.9")); // numeric, not string, compare
        assert!(!is_newer("0.2.0", "0.2.0"));
        assert!(!is_newer("0.1.9", "0.2.0"));
        assert!(is_newer("1.0.0", "1.0.0-rc.1"));
        assert!(!is_newer("1.0.0-rc.1", "1.0.0"));
        assert!(is_newer("1.0.0-rc.10", "1.0.0-rc.9"));
        assert!(!is_newer("1.0.0+build2", "1.0.0+build1"));
        assert!(!is_newer("1.0.0", "garbage"));
    }

    #[test]
    fn our_own_version_parses() {
        // `is_newer` would otherwise never see an update.
        assert!(Version::parse(CURRENT).is_ok());
    }

    #[test]
    fn release_json() {
        let l = parse_release(r#"{"tag_name":"v0.3.0","html_url":"https://x/r"}"#).unwrap();
        assert_eq!(
            (l.tag.as_str(), &l.version, l.url.as_str()),
            ("v0.3.0", &Version::new(0, 3, 0), "https://x/r")
        );
        assert!(parse_release(r#"{"message":"Not Found"}"#).is_err());
        for tag in ["nightly", "1.2", "v1.2.3.4", "vv1.2.3"] {
            let json = format!(r#"{{"tag_name":"{tag}"}}"#);
            assert!(parse_release(&json).is_err(), "{tag}");
        }
    }

    #[test]
    fn a_cached_answer_keeps_its_format() {
        // Written by an older version, or read by one after a downgrade.
        let json = r#"{"tag":"v0.3.0","version":"0.3.0","url":"https://x/r","checked_at":7}"#;
        let latest: Latest = serde_json::from_str(json).unwrap();
        assert_eq!(latest.version, Version::new(0, 3, 0));
        assert_eq!(serde_json::to_string(&latest).unwrap(), json);
    }

    #[test]
    fn the_work_folder_is_new_private_and_temporary() {
        use std::os::unix::fs::PermissionsExt;
        let parent = std::env::temp_dir().join(format!("cf-workdir-{}", std::process::id()));
        let path = parent.join("update");
        // Once where not even the parent exists, once with an old one there.
        drop(WorkDir::create(path.clone()).unwrap());
        fs::create_dir_all(path.join("left/behind")).unwrap();
        let dir = WorkDir::create(path.clone()).unwrap();
        assert_eq!(fs::read_dir(&path).unwrap().count(), 0);
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        drop(dir);
        assert!(!path.exists());
        fs::remove_dir(parent).unwrap();
    }

    #[test]
    fn a_folder_that_cannot_be_removed_is_not_used() {
        let dir = std::env::temp_dir().join(format!("cf-undeletable-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        // A folder can't be removed by a path that ends in a dot, whoever we are.
        assert!(WorkDir::create(dir.join(".")).is_err());
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn sums_lookup() {
        let sums =
            "aaa  claude-focus-x86_64-linux.tar.gz\nbbb *claude-focus-aarch64-linux.tar.gz\n";
        assert_eq!(
            expected_sum(sums, "claude-focus-x86_64-linux.tar.gz"),
            Some("aaa")
        );
        assert_eq!(
            expected_sum(sums, "claude-focus-aarch64-linux.tar.gz"),
            Some("bbb")
        );
        assert_eq!(expected_sum(sums, "other.tar.gz"), None);
    }

    #[test]
    fn a_path_is_one_word_in_a_command() {
        assert_eq!(
            shell_word("/home/zoë/Downloads/a-b_1.deb"),
            "/home/zoë/Downloads/a-b_1.deb"
        );
        assert_eq!(shell_word("/a b/$(x)"), "'/a b/$(x)'");
        assert_eq!(shell_word("/it's"), r"'/it'\''s'");
    }

    #[test]
    fn a_package_is_updated_by_the_package_manager() {
        let how = |kind: &str| how_to_update(&Channel::Package(kind.into()));
        assert!(how("deb").contains("sudo apt install ./claude-focus-"));
        assert!(how("rpm").contains("sudo dnf install https://github.com/"));
        assert!(how("aur").contains("claude-focus-bin"));
        assert!(how("nix").contains("the package manager that installed it"));
    }
}
