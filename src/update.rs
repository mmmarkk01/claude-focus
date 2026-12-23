//! `claude-focus update`: check GitHub Releases for a newer version and install
//! it. Uses the system's `curl`, `tar` and `sha256sum` (like the rest of
//! claude-focus shells out to notify-send/gdbus) rather than bundling an HTTP
//! and TLS stack into the binary.
//!
//! Install = download the release tarball for this CPU and SHA256SUMS, verify
//! the checksum, unpack, and run the tarball's own `install.sh --bin --ext`,
//! then `install.sh --hooks` — the exact path a manual update takes, so there
//! is one installer.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

const REPO: &str = "mmmarkk01/claude-focus";
/// How long a successful check is reused before asking GitHub again. The
/// unauthenticated API allows 60 requests/hour per IP; this keeps background
/// checks far below that.
const CACHE_TTL_SECS: u64 = 6 * 60 * 60;

#[derive(Debug, PartialEq)]
pub enum UpdateCmd {
    Check { json: bool, refresh: bool },
    Install { json: bool, force: bool },
}

pub fn parse(args: &[String]) -> Result<UpdateCmd, String> {
    let mut check = false;
    let mut json = false;
    let mut refresh = false;
    let mut force = false;
    for a in args {
        match a.as_str() {
            "--check" => check = true,
            "--json" => json = true,
            "--refresh" => refresh = true,
            "--force" => force = true,
            _ => return Err(usage()),
        }
    }
    match (check, force, refresh) {
        (true, true, _) => Err(usage()),
        (false, _, true) => Err(usage()),
        (true, _, _) => Ok(UpdateCmd::Check { json, refresh }),
        (false, _, _) => Ok(UpdateCmd::Install { json, force }),
    }
}

pub fn usage() -> String {
    "usage:\n  \
     claude-focus update --check [--refresh] [--json]   is a newer release out?\n  \
     claude-focus update [--force] [--json]             download and install it"
        .to_string()
}

/// "release" for binaries built by the release workflow, "source" otherwise.
/// `update` won't silently swap a developer's source build for a release.
pub fn channel() -> &'static str {
    match option_env!("CLAUDE_FOCUS_CHANNEL") {
        Some("release") => "release",
        _ => "source",
    }
}

pub fn run(cmd: UpdateCmd) -> Result<(), String> {
    match cmd {
        UpdateCmd::Check { json, refresh } => {
            let result = check(refresh);
            if json {
                // The UI reads this; errors go in the JSON, exit 0.
                println!(
                    "{}",
                    serde_json::to_string_pretty(&check_json(&result)).unwrap_or_default()
                );
                return Ok(());
            }
            let latest = result?;
            println!("{}", check_message(latest.as_ref()));
            Ok(())
        }
        UpdateCmd::Install { json, force } => {
            let result = install(force);
            if json {
                let v = match &result {
                    Ok(o) => serde_json::json!({
                        "updated": o.updated, "from": o.from, "to": o.to,
                        "relogin_needed": o.relogin_needed, "error": null,
                    }),
                    Err(e) => serde_json::json!({ "updated": false, "error": e }),
                };
                println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
                return result.map(|_| ());
            }
            let o = result?;
            if !o.updated {
                println!("claude-focus {} is already the latest release", o.from);
            } else if o.relogin_needed {
                println!("Updated claude-focus {} → {}. Log out and back in to finish updating the GNOME extension.", o.from, o.to);
            } else {
                println!("Updated claude-focus {} → {}.", o.from, o.to);
            }
            Ok(())
        }
    }
}

// ---- Checking ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Latest {
    pub tag: String,
    pub version: String,
    pub url: String,
    pub checked_at: u64,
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
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn cache_path() -> PathBuf {
    let base = match std::env::var("XDG_CACHE_HOME") {
        Ok(x) if !x.is_empty() => PathBuf::from(x),
        _ => PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".into())).join(".cache"),
    };
    base.join("claude-focus").join("update-check.json")
}

/// Ok(None) = no release published yet.
pub fn check(refresh: bool) -> Result<Option<Latest>, String> {
    let cache = cache_path();
    if !refresh {
        if let Some(cached) = std::fs::read_to_string(&cache)
            .ok()
            .and_then(|s| serde_json::from_str::<Option<Latest>>(&s).ok())
            .flatten()
        {
            if now().saturating_sub(cached.checked_at) < CACHE_TTL_SECS {
                return Ok(Some(cached));
            }
        }
    }
    let latest = fetch_latest()?;
    if let Some(parent) = cache.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&cache, serde_json::to_string(&latest).unwrap_or_default());
    Ok(latest)
}

fn fetch_latest() -> Result<Option<Latest>, String> {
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
        .map_err(|e| format!("can't run curl: {e} (install curl)"))?;
    let body = String::from_utf8_lossy(&out.stdout);
    let (json, code) = body.rsplit_once('\n').unwrap_or((&body, ""));
    if !out.status.success() {
        return Err(format!(
            "couldn't reach {url}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    match code.trim() {
        "404" => return Ok(None), // no (non-prerelease) release yet
        "200" | "000" => {}       // 000 = file:// (tests)
        other => return Err(format!("{url} answered HTTP {other}")),
    }
    parse_release(json).map(Some)
}

/// Pure: GitHub's "latest release" JSON → Latest.
pub fn parse_release(json: &str) -> Result<Latest, String> {
    let v: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("unexpected answer from GitHub: {e}"))?;
    let tag = v["tag_name"]
        .as_str()
        .ok_or("unexpected answer from GitHub: no tag_name")?
        .to_string();
    let version = tag.trim_start_matches('v').to_string();
    parse_semver(&version).ok_or_else(|| format!("latest release tag {tag:?} isn't a version"))?;
    Ok(Latest {
        url: v["html_url"].as_str().unwrap_or_default().to_string(),
        tag,
        version,
        checked_at: now(),
    })
}

fn check_json(result: &Result<Option<Latest>, String>) -> serde_json::Value {
    let current = env!("CARGO_PKG_VERSION");
    let (latest, error) = match result {
        Ok(l) => (l.as_ref(), None),
        Err(e) => (None, Some(e.as_str())),
    };
    serde_json::json!({
        "current": current,
        "channel": channel(),
        "latest": latest.map(|l| &l.version),
        "release_url": latest.map(|l| &l.url),
        "update_available": latest.is_some_and(|l| is_newer(&l.version, current)),
        "checked_at": latest.map(|l| l.checked_at),
        "error": error,
    })
}

fn check_message(latest: Option<&Latest>) -> String {
    let current = env!("CARGO_PKG_VERSION");
    match latest {
        None => format!("claude-focus {current}: no release has been published yet"),
        Some(l) if is_newer(&l.version, current) => {
            let how = if channel() == "release" {
                "run: claude-focus update".to_string()
            } else {
                "this is a source build: git pull && make update".to_string()
            };
            format!(
                "Update available: {current} → {} ({how})\n{}",
                l.version, l.url
            )
        }
        Some(_) => format!("claude-focus {current} is up to date"),
    }
}

// ---- Versions -----------------------------------------------------------------

/// "1.2.3" or "1.2.3-rc1" → (1, 2, 3, Some("rc1")).
pub fn parse_semver(v: &str) -> Option<(u64, u64, u64, Option<String>)> {
    let (core, pre) = match v.split_once('-') {
        Some((c, p)) => (c, Some(p.to_string())),
        None => (v, None),
    };
    let mut parts = core.split('.').map(|p| p.parse::<u64>().ok());
    let (a, b, c) = (parts.next()??, parts.next()??, parts.next()??);
    if parts.next().is_some() {
        return None;
    }
    Some((a, b, c, pre))
}

/// Whether `candidate` is a newer version than `current`. A pre-release sorts
/// before its release (1.0.0-rc1 < 1.0.0). Unparseable = not newer.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    let (Some(a), Some(b)) = (parse_semver(candidate), parse_semver(current)) else {
        return false;
    };
    let core = (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2));
    match core {
        std::cmp::Ordering::Equal => match (&a.3, &b.3) {
            (None, Some(_)) => true,
            (Some(x), Some(y)) => x > y,
            _ => false,
        },
        o => o == std::cmp::Ordering::Greater,
    }
}

// ---- Installing ---------------------------------------------------------------

pub struct Installed {
    pub updated: bool,
    pub from: String,
    pub to: String,
    pub relogin_needed: bool,
}

fn arch() -> Result<&'static str, String> {
    match std::env::consts::ARCH {
        "x86_64" => Ok("x86_64"),
        "aarch64" => Ok("aarch64"),
        other => Err(format!(
            "no prebuilt release for this CPU ({other}); build from source"
        )),
    }
}

fn install(force: bool) -> Result<Installed, String> {
    let current = env!("CARGO_PKG_VERSION").to_string();
    if channel() != "release" && !force {
        return Err(
            "this claude-focus was built from source; update it with `git pull && make update` \
                    (or `claude-focus update --force` to switch to the prebuilt release)"
                .into(),
        );
    }
    let arch = arch()?;
    for tool in ["curl", "tar", "sha256sum"] {
        if !runs(tool) {
            return Err(format!("{tool} is needed to update but wasn't found"));
        }
    }
    let latest = check(true)?.ok_or("no release has been published yet")?;
    if !is_newer(&latest.version, &current) && !force {
        return Ok(Installed {
            updated: false,
            from: current.clone(),
            to: current,
            relogin_needed: false,
        });
    }

    let dir = std::env::temp_dir().join(format!("claude-focus-update-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("can't create {}: {e}", dir.display()))?;
    let result = download_and_install(&dir, &latest, arch);
    let _ = std::fs::remove_dir_all(&dir);
    let relogin_needed = result?;
    Ok(Installed {
        updated: true,
        from: current,
        to: latest.version,
        relogin_needed,
    })
}

/// Returns whether the installer asked for a log-out.
fn download_and_install(dir: &Path, latest: &Latest, arch: &str) -> Result<bool, String> {
    let name = format!("claude-focus-{arch}-linux.tar.gz");
    let base = format!("{}/{}", download_base(), latest.tag);
    let tarball = dir.join(&name);
    let sums = dir.join("SHA256SUMS");
    download(&format!("{base}/{name}"), &tarball)?;
    download(&format!("{base}/SHA256SUMS"), &sums)?;

    let sums_text =
        std::fs::read_to_string(&sums).map_err(|e| format!("can't read SHA256SUMS: {e}"))?;
    let expected =
        expected_sum(&sums_text, &name).ok_or(format!("SHA256SUMS has no entry for {name}"))?;
    let actual = sha256(&tarball)?;
    if !actual.eq_ignore_ascii_case(&expected) {
        return Err(format!(
            "checksum mismatch for {name}: refusing to install (download corrupted?)"
        ));
    }

    let status = Command::new("tar")
        .arg("-xzf")
        .arg(&tarball)
        .arg("-C")
        .arg(dir)
        .status()
        .map_err(|e| format!("can't run tar: {e}"))?;
    if !status.success() {
        return Err(format!("couldn't unpack {name}"));
    }
    let root = dir.join("claude-focus");
    let shipped = std::fs::read_to_string(root.join("VERSION")).unwrap_or_default();
    if shipped.trim() != latest.version {
        return Err(format!(
            "release {} contains version {:?}; refusing to install",
            latest.tag,
            shipped.trim()
        ));
    }

    let installer = |flags: &[&str]| {
        Command::new("bash")
            .arg(root.join("install.sh"))
            .args(flags)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("can't run the release's install.sh: {e}"))
    };
    let out = installer(&["--bin", "--ext"])?;
    let log = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if !out.status.success() {
        return Err(format!("the release's install.sh failed:\n{}", log.trim()));
    }
    // The new version may need more Claude Code hooks. It's installed and works
    // without them, so a failure here (say, a broken settings.json) isn't one
    // of the update; doctor, which the UI runs next, reports the broken file or
    // the missing hooks.
    let _ = installer(&["--hooks"]);
    Ok(log.contains("Log out/in"))
}

/// Pure: the hash for `name` in a `sha256sum` listing.
pub fn expected_sum(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|l| {
        let (hash, file) = l.split_once(char::is_whitespace)?;
        (file.trim().trim_start_matches('*') == name).then(|| hash.to_string())
    })
}

fn curl() -> Command {
    let mut c = Command::new("curl");
    c.args(["--max-time", "120", "--location"]);
    c
}

fn download(url: &str, to: &Path) -> Result<(), String> {
    let out = curl()
        .args(["-fsS", "-o"])
        .arg(to)
        .arg(url)
        .output()
        .map_err(|e| format!("can't run curl: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "download failed: {url}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(())
}

fn sha256(path: &Path) -> Result<String, String> {
    let out = Command::new("sha256sum")
        .arg(path)
        .output()
        .map_err(|e| format!("can't run sha256sum: {e}"))?;
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .next()
        .map(str::to_string)
        .ok_or_else(|| "sha256sum gave no output".into())
}

fn runs(tool: &str) -> bool {
    Command::new(tool)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn parse_args() {
        assert_eq!(
            parse(&s(&[])),
            Ok(UpdateCmd::Install {
                json: false,
                force: false
            })
        );
        assert_eq!(
            parse(&s(&["--force", "--json"])),
            Ok(UpdateCmd::Install {
                json: true,
                force: true
            })
        );
        assert_eq!(
            parse(&s(&["--check"])),
            Ok(UpdateCmd::Check {
                json: false,
                refresh: false
            })
        );
        assert_eq!(
            parse(&s(&["--check", "--refresh", "--json"])),
            Ok(UpdateCmd::Check {
                json: true,
                refresh: true
            })
        );
        assert!(parse(&s(&["--check", "--force"])).is_err());
        assert!(parse(&s(&["--refresh"])).is_err());
        assert!(parse(&s(&["--nope"])).is_err());
    }

    #[test]
    fn semver_order() {
        assert!(is_newer("0.3.0", "0.2.0"));
        assert!(is_newer("1.0.0", "0.99.99"));
        assert!(is_newer("0.2.10", "0.2.9")); // numeric, not string, compare
        assert!(!is_newer("0.2.0", "0.2.0"));
        assert!(!is_newer("0.1.9", "0.2.0"));
        assert!(is_newer("1.0.0", "1.0.0-rc1"));
        assert!(!is_newer("1.0.0-rc1", "1.0.0"));
        assert!(is_newer("1.0.0-rc2", "1.0.0-rc1"));
        assert!(!is_newer("garbage", "0.1.0"));
        assert_eq!(parse_semver("1.2"), None);
        assert_eq!(parse_semver("1.2.3.4"), None);
    }

    #[test]
    fn release_json() {
        let l = parse_release(r#"{"tag_name":"v0.3.0","html_url":"https://x/r"}"#).unwrap();
        assert_eq!(
            (l.tag.as_str(), l.version.as_str(), l.url.as_str()),
            ("v0.3.0", "0.3.0", "https://x/r")
        );
        assert!(parse_release(r#"{"message":"Not Found"}"#).is_err());
        assert!(parse_release(r#"{"tag_name":"nightly"}"#).is_err());
    }

    #[test]
    fn sums_lookup() {
        let sums =
            "aaa  claude-focus-x86_64-linux.tar.gz\nbbb *claude-focus-aarch64-linux.tar.gz\n";
        assert_eq!(
            expected_sum(sums, "claude-focus-x86_64-linux.tar.gz").as_deref(),
            Some("aaa")
        );
        assert_eq!(
            expected_sum(sums, "claude-focus-aarch64-linux.tar.gz").as_deref(),
            Some("bbb")
        );
        assert_eq!(expected_sum(sums, "other.tar.gz"), None);
    }

    #[test]
    fn test_builds_are_source_channel() {
        assert_eq!(channel(), "source");
    }
}
