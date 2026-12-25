//! Making text from elsewhere fit to show.

/// Collapse whitespace, drop control and text-direction characters (this ends
/// up in a menu, a window title and a terminal), and cut to a length a menu row
/// can use. `None` when nothing is left. The joiners U+200C and U+200D stay:
/// Persian words and combined emoji need them.
pub fn one_line(text: &str) -> Option<String> {
    const MAX: usize = 200;
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{61c}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
    };
    let words: Vec<String> = text
        .split_whitespace()
        .map(|w| w.chars().filter(|c| !hidden(*c)).collect::<String>())
        .filter(|w| !w.is_empty())
        .collect();
    let line = words.join(" ");
    match line.char_indices().nth(MAX) {
        Some((cut, _)) => Some(format!("{}…", line[..cut].trim_end())),
        None => (!line.is_empty()).then_some(line),
    }
}

/// The name of the project in `cwd`: its last folder, ready to show. `None` for
/// an empty path or the root.
pub fn project_name(cwd: &str) -> Option<String> {
    let folder = std::path::Path::new(cwd).file_name()?;
    one_line(&folder.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_name_is_the_last_folder() {
        assert_eq!(project_name("/home/u/my app/").as_deref(), Some("my app"));
        assert_eq!(project_name("/"), None);
        assert_eq!(project_name(""), None);
    }

    #[test]
    fn project_name_keeps_joiners() {
        for name in ["👨\u{200d}👩\u{200d}👧", "می\u{200c}خواهم"] {
            assert_eq!(project_name(name).as_deref(), Some(name));
        }
        let hidden = "a\u{61c}\u{200b}\u{200e}\u{200f}\u{202e}\u{feff}b";
        assert_eq!(project_name(hidden).as_deref(), Some("ab"));
    }

    #[test]
    fn project_name_has_no_escape_sequences() {
        let name = project_name("/tmp/a\u{7}\u{1b}]52;c;aGk=\u{7}\u{9c}b");
        assert_eq!(name.as_deref(), Some("a]52;c;aGk=b"));
        assert_eq!(project_name("/tmp/\u{1b}\u{7}"), None);
    }
}
