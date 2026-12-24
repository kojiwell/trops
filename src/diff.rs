//! Compares two versions of a file.

use std::time::Duration;

use similar::{ChangeTag, TextDiff};

/// Git also looks at this much to tell text from other files.
const START: usize = 8000;
/// Then the result is still right, but may be longer than needed.
const PATIENCE: Duration = Duration::from_secs(1);

/// The difference in the usual form of `diff -u`, without the two lines with
/// the names of the files. Empty if both are the same.
pub fn unified(before: &[u8], after: &[u8]) -> String {
    if before == after {
        return String::new();
    }
    let is_binary = |content: &[u8]| content.iter().take(START).any(|byte| *byte == 0);
    if is_binary(before) || is_binary(after) {
        return format!(
            "Not a text file: {} bytes before, {} bytes after\n",
            before.len(),
            after.len()
        );
    }
    let mut config = TextDiff::configure();
    let diff = config.timeout(PATIENCE).diff_lines(before, after);
    let mut text = String::new();
    for hunk in diff.unified_diff().context_radius(3).iter_hunks() {
        text += &format!("{}\n", hunk.header());
        for change in hunk.iter_changes() {
            text += match change.tag() {
                ChangeTag::Delete => "-",
                ChangeTag::Insert => "+",
                ChangeTag::Equal => " ",
            };
            text += &String::from_utf8_lossy(change.value());
            if change.missing_newline() {
                text += "\n\\ No newline at end of file\n";
            }
        }
    }
    text
}

/// For a terminal: with colours, and without characters that control it.
pub fn for_terminal(diff: &str, colours: bool) -> String {
    let mut text = String::new();
    for line in diff.split_inclusive('\n') {
        let line = line.strip_suffix('\n').unwrap_or(line);
        let colour = match line.as_bytes().first() {
            _ if !colours => None,
            Some(b'+') => Some("32"),
            Some(b'-') => Some("31"),
            Some(b'@') => Some("36"),
            _ => None,
        };
        let line = visible(line);
        match colour {
            Some(colour) => text += &format!("\x1b[{colour}m{line}\x1b[0m\n"),
            None => text += &format!("{line}\n"),
        }
    }
    text
}

/// Shows control characters in the way of `cat -v`, such as `^[`.
pub fn visible(text: &str) -> String {
    let mut result = String::new();
    for c in text.chars() {
        match c {
            '\t' => result.push(c),
            '\0'..'\x20' | '\x7f' => {
                result.push('^');
                result.push(char::from(c as u8 ^ 0x40));
            }
            c if c.is_control() => result.push('\u{fffd}'),
            c => result.push(c),
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn differences() {
        assert_eq!(unified(b"a\nb\n", b"a\nb\n"), "");
        assert_eq!(
            unified(b"a\nb\nc\n", b"a\nx\nc\n"),
            "@@ -1,3 +1,3 @@\n a\n-b\n+x\n c\n"
        );
        assert_eq!(
            unified(b"", b"new"),
            "@@ -0,0 +1 @@\n+new\n\\ No newline at end of file\n"
        );
        assert_eq!(
            unified(b"a\0", b"a"),
            "Not a text file: 2 bytes before, 1 bytes after\n"
        );
    }

    #[test]
    fn a_large_difference_does_not_take_long() {
        let text = |step: usize| {
            let lines = (0..100_000).map(|n| format!("{}\n", n * step % 7919));
            lines.collect::<String>().into_bytes()
        };
        let start = std::time::Instant::now();
        assert!(!unified(&text(3), &text(5)).is_empty());
        assert!(start.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn the_terminal_is_not_controlled_by_a_file() {
        assert_eq!(
            for_terminal("+a\x1b[2J\tb\r\n c\n", true),
            "\x1b[32m+a^[[2J\tb^M\x1b[0m\n c\n"
        );
        assert_eq!(for_terminal("-a\n", false), "-a\n");
    }
}
