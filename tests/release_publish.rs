//! Runs the last step of .github/workflows/release.yml, taken from the
//! workflow file itself, against a stub `gh`. A mistake there reaches users:
//! the install links and `claude-focus update` serve whatever is "latest".

use std::process::Command;

const WORKFLOW: &str = include_str!("../.github/workflows/release.yml");
const STEP: &str = "- name: Attach the files and publish";
const REPO: &str = "owner/repo";
/// What the build jobs made, and the checksums. As `dist/*` lists them.
const FILES: [&str; 7] = [
    "SHA256SUMS",
    "claude-focus-aarch64-linux.tar.gz",
    "claude-focus-aarch64.deb",
    "claude-focus-aarch64.rpm",
    "claude-focus-x86_64-linux.tar.gz",
    "claude-focus-x86_64.deb",
    "claude-focus-x86_64.rpm",
];

/// Stands in for `gh`: logs the calls that change a release and answers only
/// the two lookups the step should make. A shell function rather than a script
/// on PATH, because running a file another test thread has just written can
/// fail with "Text file busy".
const GH: &str = r#"
gh() {
  if [ "$GH_REPO" != owner/repo ] || [ -z "$GH_TOKEN" ]; then
    echo "gh: no repository or token" >&2; return 1
  fi
  case "$*" in
    "release view $EXPECT_TAG --json isDraft --jq .isDraft")
      if [ -z "$DRAFT" ]; then echo "release not found" >&2; return 1; fi
      echo "$DRAFT" ;;
    "release list --exclude-drafts --exclude-pre-releases --limit 100 --json tagName --jq .[].tagName")
      if [ "$PUBLISHED" = error ]; then echo "HTTP 502" >&2; return 1; fi
      if [ -n "$PUBLISHED" ]; then printf '%s\n' $PUBLISHED; fi ;;
    "release upload "*) echo "$*" >&3; return "${UPLOAD_EXIT:-0}" ;;
    "release edit "*) echo "$*" >&3 ;;
    *) echo "unexpected: gh $*" >&2; return 1 ;;
  esac
}
"#;

/// The step's `env:` with its expressions filled in, and its script.
fn publish_step(tag: &str) -> (Vec<(String, String)>, String) {
    let step = WORKFLOW.split_once(STEP).expect("the publish step").1;
    let (head, body) = step.split_once("run: |\n").expect("its script");
    let env = head.split_once("env:\n").expect("its env").1;
    let env = env
        .lines()
        .filter_map(|l| l.trim().split_once(": "))
        .map(|(name, value)| {
            let value = match value {
                "${{ github.token }}" => "token",
                "${{ github.repository }}" => REPO,
                "${{ inputs.tag }}" => tag,
                other => panic!("{name}: no value for {other}"),
            };
            (name.to_string(), value.to_string())
        })
        .collect();
    let script = body
        .lines()
        .take_while(|l| l.is_empty() || l.starts_with("          "))
        .map(|l| l.trim_start().to_string() + "\n")
        .collect();
    (env, script)
}

struct Run {
    ok: bool,
    /// The calls that change the release, in order.
    writes: Vec<String>,
}

fn publish(name: &str, tag: &str, env: &[(&str, &str)]) -> Run {
    let root = std::env::temp_dir().join(format!("cf-publish-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("dist")).unwrap();
    for f in FILES {
        std::fs::write(root.join("dist").join(f), "x").unwrap();
    }

    let (step_env, script) = publish_step(tag);
    let status = Command::new("bash")
        // How GitHub runs a step that names no shell.
        .args(["-e", "-c", &format!("exec 3>writes.log\n{GH}\n{script}")])
        .current_dir(&root)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C")
        .envs(step_env)
        .env("EXPECT_TAG", tag)
        .envs(env.iter().copied())
        .output()
        .unwrap()
        .status;
    let writes = std::fs::read_to_string(root.join("writes.log"))
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    let _ = std::fs::remove_dir_all(&root);
    Run {
        ok: status.success(),
        writes,
    }
}

fn upload(tag: &str) -> String {
    let files = FILES.map(|f| format!("dist/{f}")).join(" ");
    format!("release upload {tag} {files} --clobber")
}

fn edit(tag: &str, latest: bool) -> String {
    format!("release edit {tag} --draft=false --latest={latest}")
}

#[test]
fn draft_gets_its_files_and_then_becomes_latest() {
    let env = [("DRAFT", "true"), ("PUBLISHED", "v0.9.0 v0.2.0")];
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
    let env = [("DRAFT", "true"), ("PUBLISHED", "v0.10.0 v0.8.0")];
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

#[test]
fn failed_lookup_of_published_releases_publishes_nothing() {
    let env = [("DRAFT", "true"), ("PUBLISHED", "error")];
    let run = publish("lookup-fails", "v0.9.0", &env);
    assert!(!run.ok);
    assert_eq!(run.writes, [upload("v0.9.0")]);
}
