//! Runs the title check of .github/workflows/pr-title.yml, taken from the
//! workflow file itself. release-please skips a title it can't parse without
//! an error, so one that slips through is missing from the release.

use std::process::Command;

const WORKFLOW: &str = include_str!("../.github/workflows/pr-title.yml");
const CONFIG: &str = include_str!("../release-please-config.json");

fn script() -> String {
    assert!(WORKFLOW.contains("TITLE: ${{ github.event.pull_request.title }}\n"));
    let body = WORKFLOW.split_once("run: |\n").expect("the script").1;
    body.lines()
        .map(|l| l.trim_start().to_string() + "\n")
        .collect()
}

fn accepts(title: &str) -> bool {
    Command::new("bash")
        .args(["-e", "-c", &script()])
        .env("TITLE", title)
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
        "Release: top bar menu (v0.2.0)",
        "Add `claude-focus update` and update-available UI (stage 3)",
    ] {
        assert!(!accepts(title), "{title}");
    }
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
