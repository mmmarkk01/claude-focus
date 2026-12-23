//! Runs the title check of .github/workflows/pr-title.yml, taken from the
//! workflow file itself. release-please skips a title it can't parse without
//! an error, so one that slips through is missing from the release.

use std::process::Command;

const WORKFLOW: &str = include_str!("../.github/workflows/pr-title.yml");
const CONFIG: &str = include_str!("../release-please-config.json");

/// Answers only the title lookup; an unset TITLE makes it fail.
const GH: &str = r#"
gh() {
  if [ -z "$GH_TOKEN" ] || [ "$*" != "api repos/owner/repo/pulls/7 --jq .title" ]; then
    echo "unexpected: gh $*" >&2; return 1
  fi
  if [ -z "${TITLE+set}" ]; then echo "HTTP 502" >&2; return 1; fi
  printf '%s\n' "$TITLE"
}
"#;

/// The step's `env:` with its expressions filled in.
fn step_env() -> Vec<(String, String)> {
    let env = WORKFLOW.split_once("env:\n").expect("the env").1;
    let env = env.split_once("run: |\n").expect("the script").0;
    env.lines()
        .filter_map(|l| l.trim().split_once(": "))
        .map(|(name, value)| {
            let value = match value {
                "${{ github.token }}" => "token",
                "${{ github.repository }}" => "owner/repo",
                "${{ github.event.pull_request.number }}" => "7",
                other => panic!("{name}: no value for {other}"),
            };
            (name.to_string(), value.to_string())
        })
        .collect()
}

fn script() -> String {
    let body = WORKFLOW.split_once("run: |\n").expect("the script").1;
    body.lines()
        .map(|l| l.trim_start().to_string() + "\n")
        .collect()
}

fn accepts(title: &str) -> bool {
    check(Some(title))
}

fn check(title: Option<&str>) -> bool {
    Command::new("bash")
        .args(["-e", "-c", &format!("{GH}\n{}", script())])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .envs(step_env())
        .envs(title.map(|t| ("TITLE", t)))
        .output()
        .unwrap()
        .status
        .success()
}

#[test]
fn conventional_titles_pass() {
    for title in [
        "fix: x",
        "feat!: x",
        "feat(update)!: x",
        "feat(update): add `x` $(false) \"y\" (#9)",
        "chore(staging): release 0.2.1",
    ] {
        assert!(accepts(title), "{title}");
    }
}

#[test]
fn other_titles_fail() {
    for title in [
        "",
        "Fix x",
        "Fix: x",
        "wip: x",
        "fix:x",
        "fix: ",
        "fix x",
        "feat!!: x",
        "Revert \"fix: x\"",
        "Release: top bar menu (v0.2.0)",
        "Add `claude-focus update` and update-available UI (stage 3)",
    ] {
        assert!(!accepts(title), "{title}");
    }
}

#[test]
fn failed_title_lookup_fails_the_check() {
    assert!(!check(None));
}

#[test]
fn scopes_release_please_cannot_parse_fail() {
    for scope in ["(update())", "()", "(a)(b)", "(ci))", "((a)"] {
        for bang in ["", "!"] {
            let title = format!("feat{scope}{bang}: x");
            assert!(!accepts(&title), "{title}");
        }
    }
}

#[test]
fn types_are_the_ones_in_the_changelog_config() {
    let config: serde_json::Value = serde_json::from_str(CONFIG).unwrap();
    let configured: Vec<&str> = config["packages"]["."]["changelog-sections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["type"].as_str().unwrap())
        .collect();
    let checked = script();
    let checked = checked.split_once("types='").unwrap().1;
    let checked = checked.split_once('\'').unwrap().0;
    assert_eq!(checked.split('|').collect::<Vec<_>>(), configured);
}
