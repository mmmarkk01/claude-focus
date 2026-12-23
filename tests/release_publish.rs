//! Runs the last step of .github/workflows/release.yml, taken from the
//! workflow file itself, against a stub `gh`. A mistake there reaches users:
//! the install links and `claude-focus update` serve whatever is "latest".

use std::path::PathBuf;
use std::process::Command;

const WORKFLOW: &str = include_str!("../.github/workflows/release.yml");
const STEP: &str = "- name: Attach the files and publish";

/// Logs each call. `gh release view TAG` answers $DRAFT (unset: no such
/// release); without a tag it answers $LATEST, as gh does.
const GH: &str = r#"#!/usr/bin/env bash
echo "$*" >> "$GH_LOG"
case "$1 $2" in
  "release view")
    if [ "$3" = "$TAG" ]; then answer="$DRAFT"; else answer="$LATEST"; fi
    if [ -z "$answer" ]; then echo "release not found" >&2; exit 1; fi
    echo "$answer" ;;
  "release upload") exit "${UPLOAD_EXIT:-0}" ;;
esac
"#;

fn publish_script() -> String {
    let step = WORKFLOW.split_once(STEP).expect("the publish step").1;
    let body = step.split_once("run: |\n").expect("its script").1;
    body.lines()
        .take_while(|l| l.is_empty() || l.starts_with("          "))
        .map(|l| l.trim_start().to_string() + "\n")
        .collect()
}

struct Run {
    ok: bool,
    /// The calls that change the release, in order.
    writes: Vec<String>,
}

fn publish(name: &str, tag: &str, env: &[(&str, &str)]) -> Run {
    use std::os::unix::fs::PermissionsExt;
    let root: PathBuf =
        std::env::temp_dir().join(format!("cf-publish-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("bin")).unwrap();
    std::fs::create_dir_all(root.join("dist")).unwrap();
    for f in [
        "SHA256SUMS",
        "claude-focus-aarch64-linux.tar.gz",
        "claude-focus-x86_64-linux.tar.gz",
    ] {
        std::fs::write(root.join("dist").join(f), "x").unwrap();
    }
    let gh = root.join("bin/gh");
    std::fs::write(&gh, GH).unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();

    let log = root.join("gh.log");
    let path = format!("{}:/usr/bin:/bin", root.join("bin").display());
    let status = Command::new("bash")
        // How GitHub runs a step that names no shell.
        .args(["-e", "-c", &publish_script()])
        .current_dir(&root)
        .env_clear()
        .env("PATH", path)
        .env("LC_ALL", "C")
        .env("GH_LOG", &log)
        .env("TAG", tag)
        .envs(env.iter().copied())
        .output()
        .unwrap()
        .status;
    let writes = std::fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.starts_with("release view"))
        .map(String::from)
        .collect();
    let _ = std::fs::remove_dir_all(&root);
    Run {
        ok: status.success(),
        writes,
    }
}

fn upload(tag: &str) -> String {
    format!(
        "release upload {tag} dist/SHA256SUMS dist/claude-focus-aarch64-linux.tar.gz \
         dist/claude-focus-x86_64-linux.tar.gz --clobber"
    )
}

fn edit(tag: &str, latest: bool) -> String {
    format!("release edit {tag} --draft=false --latest={latest}")
}

#[test]
fn draft_gets_its_files_and_then_becomes_latest() {
    let env = [("DRAFT", "true"), ("LATEST", "v0.9.0")];
    let run = publish("draft", "v0.10.0", &env);
    assert!(run.ok);
    assert_eq!(run.writes, [upload("v0.10.0"), edit("v0.10.0", true)]);
}

#[test]
fn first_release_becomes_latest() {
    let run = publish("first", "v0.3.0", &[("DRAFT", "true")]);
    assert!(run.ok);
    assert_eq!(run.writes, [upload("v0.3.0"), edit("v0.3.0", true)]);
}

#[test]
fn older_draft_does_not_take_latest_from_a_newer_release() {
    let env = [("DRAFT", "true"), ("LATEST", "v0.10.0")];
    let run = publish("older", "v0.9.0", &env);
    assert!(run.ok);
    assert_eq!(run.writes, [upload("v0.9.0"), edit("v0.9.0", false)]);
}

#[test]
fn published_or_missing_release_is_left_alone() {
    let run = publish("published", "v0.3.0", &[("DRAFT", "false")]);
    assert!(!run.ok);
    assert!(run.writes.is_empty(), "{:?}", run.writes);

    let run = publish("missing", "v0.3.0", &[]);
    assert!(!run.ok);
    assert!(run.writes.is_empty(), "{:?}", run.writes);
}

#[test]
fn failed_upload_leaves_the_draft_unpublished() {
    let env = [("DRAFT", "true"), ("UPLOAD_EXIT", "1")];
    let run = publish("upload-fails", "v0.3.0", &env);
    assert!(!run.ok);
    assert_eq!(run.writes, [upload("v0.3.0")]);
}
