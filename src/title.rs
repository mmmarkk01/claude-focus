//! The terminal title that tells which window shows a session.
//!
//! The extension looks for a session's marker (`focus::session_marker`) in the
//! window titles. Claude Code writes a title of its own while it works, so the
//! marker is added whenever Claude starts waiting for the user, and is gone when
//! Claude goes on. Recorded with Claude Code 2.1.358:
//! - A hook's `terminalSequence` is written once the hook has exited. That's why
//!   the hook can't look for its own marker, and leaves that to a process that
//!   waits for `VISIBLE_AFTER`.
//! - A permission prompt doesn't wait for the PermissionRequest hook. Claude Code
//!   writes its title once, right after the prompt opens, and then not until it
//!   works again. A hook that is done sooner than that loses its marker.

use serde::Deserialize;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::Duration;

use crate::focus;
use crate::text::{one_line, project_name};
use crate::HookInput;

/// How long a PermissionRequest hook waits for Claude Code to write its title.
pub const AFTER_CLAUDE: Duration = Duration::from_millis(100);

/// How long after the start of a hook its title is on the window, the wait for
/// `AFTER_CLAUDE` included.
pub const VISIBLE_AFTER: Duration = Duration::from_millis(400);

/// Claude Code can write a title only every megabyte or so. Reading this much
/// takes a few milliseconds.
const TRANSCRIPT_TAIL: u64 = 4 << 20;

/// The title for a new session: `claude · <project> [cf:<id8>]`. `None` without
/// a session id. It stays when Claude Code's own title is turned off.
pub fn at_start(input: &HookInput) -> Option<String> {
    let marker = marker(input)?;
    Some(match input.cwd.as_deref().and_then(project_name) {
        Some(project) => format!("claude \u{b7} {project} {marker}"),
        None => format!("claude {marker}"),
    })
}

/// The title for a session that waits for the user: Claude Code's own with the
/// marker behind it, `✳ Fix login bug [cf:<id8>]`. Before the session has a name
/// it's the one from the start. `None` where nothing looks for the marker.
pub fn while_waiting(input: &HookInput) -> Option<String> {
    if !focus::is_gnome(focus::current_desktop().as_deref()) {
        return None;
    }
    let name = input
        .transcript_path
        .as_deref()
        .and_then(|path| session_name(Path::new(path)));
    match name {
        Some(name) => Some(format!("\u{2733} {name} {}", marker(input)?)),
        None => at_start(input),
    }
}

/// What a hook prints to have Claude Code set the terminal's title: an OSC 2
/// escape sequence, ended by BEL.
pub fn hook_output(title: &str) -> String {
    let osc = format!("\u{1b}]2;{title}\u{7}");
    serde_json::json!({ "terminalSequence": osc }).to_string()
}

fn marker(input: &HookInput) -> Option<String> {
    input.session_id.as_deref().and_then(focus::session_marker)
}

/// The lines of a transcript that name the session. The format isn't documented,
/// so not finding one must be fine.
#[derive(Deserialize)]
#[serde(tag = "type")]
enum NameLine {
    /// Given by the user, so it wins.
    #[serde(rename = "custom-title")]
    Custom {
        #[serde(rename = "customTitle")]
        name: String,
    },
    #[serde(rename = "ai-title")]
    Ai {
        #[serde(rename = "aiTitle")]
        name: String,
    },
}

/// The name that Claude Code shows for the session with this transcript.
fn session_name(transcript: &Path) -> Option<String> {
    let mut file = File::open(transcript).ok()?;
    let skipped = file.metadata().ok()?.len().saturating_sub(TRANSCRIPT_TAIL);
    file.seek(SeekFrom::Start(skipped)).ok()?;
    let mut tail = Vec::new();
    file.take(TRANSCRIPT_TAIL).read_to_end(&mut tail).ok()?;
    name_in(&String::from_utf8_lossy(&tail))
}

fn name_in(lines: &str) -> Option<String> {
    let mut by_claude = None;
    for line in lines.lines().rev().filter(|l| l.contains("-title\"")) {
        match serde_json::from_str(line) {
            Ok(NameLine::Custom { name }) => return one_line(&name),
            Ok(NameLine::Ai { name }) => by_claude = by_claude.or_else(|| one_line(&name)),
            Err(_) => {}
        }
    }
    by_claude
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(json: &str) -> HookInput {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn a_new_session_is_named_after_its_project() {
        let title = |json| at_start(&input(json));
        assert_eq!(
            title(r#"{"session_id":"50613d2b-7490","cwd":"/home/u/claude-focus"}"#).as_deref(),
            Some("claude \u{b7} claude-focus [cf:50613d2b]")
        );
        assert_eq!(
            title(r#"{"session_id":"50613d2b-7490"}"#).as_deref(),
            Some("claude [cf:50613d2b]")
        );
        assert_eq!(title(r#"{"cwd":"/x"}"#), None);
        assert_eq!(title(r#"{"session_id":"","cwd":"/x"}"#), None);
    }

    #[test]
    fn hook_output_is_an_osc_2_sequence() {
        let v: serde_json::Value = serde_json::from_str(&hook_output("a \"b\"")).unwrap();
        assert_eq!(v["terminalSequence"], "\u{1b}]2;a \"b\"\u{7}");
    }

    #[test]
    fn the_name_is_the_last_one_and_the_users_goes_first() {
        let ai = |name| format!(r#"{{"type":"ai-title","aiTitle":"{name}","sessionId":"s"}}"#);
        let own = r#"{"type":"custom-title","customTitle":"mine","sessionId":"s"}"#;
        // What was said about titles isn't one, nor is a line cut in half.
        let said = r#"{"type":"user","message":"{\"type\":\"ai-title\",\"aiTitle\":\"said\"}"}"#;
        let name = |lines: &[&str]| name_in(&lines.join("\n"));
        let (old, new) = (ai("old"), ai("new"));
        assert_eq!(name(&[&old, &new, said]).as_deref(), Some("new"));
        assert_eq!(name(&[own, &old, &new]).as_deref(), Some("mine"));
        assert_eq!(name(&[&old[9..], said]), None);
        assert_eq!(name(&[]), None);
    }

    #[test]
    fn a_name_cannot_add_escape_sequences() {
        let line = r#"{"type":"ai-title","aiTitle":"a\u0007\u001b]52;c;aGk=\u0007\nb"}"#;
        assert_eq!(name_in(line).as_deref(), Some("a]52;c;aGk= b"));
        assert_eq!(name_in(r#"{"type":"ai-title","aiTitle":"\u001b"}"#), None);
    }

    #[test]
    fn only_the_end_of_a_long_transcript_is_read() {
        let path = std::env::temp_dir().join(format!("cf-transcript-{}", std::process::id()));
        let line = r#"{"type":"ai-title","aiTitle":"name"}"#;
        let after = |bytes: u64| {
            let rest = "x".repeat(usize::try_from(bytes).unwrap());
            std::fs::write(&path, format!("{line}\n{rest}")).unwrap();
            session_name(&path)
        };
        let near = after(TRANSCRIPT_TAIL - 100);
        let far = after(TRANSCRIPT_TAIL);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(near.as_deref(), Some("name"));
        assert_eq!(far, None);
        assert_eq!(session_name(&path), None);
    }
}
