//! Finds the output of an earlier command in the window of tmux.

use std::process::Command;

use regex::Regex;

#[derive(Debug, thiserror::Error)]
pub enum TmuxError {
    #[error("cannot start tmux: {0}")]
    Start(std::io::Error),
    #[error("tmux failed: {0}")]
    Failed(String),
}

/// Everything that the pane still holds, with long lines in one piece.
pub fn pane(id: &str) -> Result<String, TmuxError> {
    let output = Command::new("tmux")
        .args(["capture-pane", "-p", "-J", "-S", "-", "-t", id])
        .output()
        .map_err(TmuxError::Start)?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        let message = String::from_utf8_lossy(&output.stderr);
        Err(TmuxError::Failed(message.trim().to_owned()))
    }
}

/// The lines that a command printed.
///
/// `later` are the commands that ran after it, the newest one first. At the
/// end of the pane is the command that asks for this. `prompt_lines` is the
/// height of a prompt.
pub fn output_of(pane: &str, command: &str, later: &[&str], prompt_lines: usize) -> Option<String> {
    let lines: Vec<&str> = pane.lines().map(str::trim_end).collect();
    let last = lines.iter().rposition(|line| !line.is_empty())?;
    let asking = find(&lines, "trops capture --last").map_or(last, |rows| rows.first);
    let mut end = (asking + 1).checked_sub(prompt_lines)?;
    for command in later {
        let rows = find(&lines[..end], command)?;
        let earlier = command.lines().count().saturating_sub(1);
        end = (rows.first + 1).checked_sub(earlier + prompt_lines)?;
    }
    let start = find(&lines[..end], command)?.last + 1;
    let output = lines[start..end].join("\n");
    let output = output.trim_end();
    Some(if output.is_empty() {
        String::new()
    } else {
        format!("{output}\n")
    })
}

struct Rows {
    first: usize,
    last: usize,
}

/// The last place that shows a prompt with this command. For a command with
/// several lines, this is about its last one.
fn find(lines: &[&str], command: &str) -> Option<Rows> {
    let typed = command.lines().last()?.trim();
    // Without knowing where a secret ends, a part of it could be taken for
    // output.
    if typed.is_empty() || typed.ends_with("[masked]") {
        return None;
    }
    let pattern = |text: &str| {
        let parts: Vec<String> = text.split("[masked]").map(regex::escape).collect();
        parts.join(".+")
    };
    // Something stands before the command, and a prompt on the right side of
    // the window can follow it.
    let one_line = Regex::new(&format!(r"^.*\s{}(?:\s\s.*)?$", pattern(typed))).ok()?;
    // Shells break a long line themselves, and tmux does not know that both
    // parts belong together. So spaces and line breaks are not compared.
    let dense = |text: &str| -> String { text.split_whitespace().collect() };
    let typed = dense(typed);
    let several_lines = Regex::new(&format!(r"{}$", pattern(&typed))).ok()?;
    let end = typed.chars().last()?;

    (0..lines.len()).rev().find_map(|last| {
        if one_line.is_match(lines[last]) {
            return Some(Rows { first: last, last });
        }
        if !lines[last].ends_with(end) {
            return None;
        }
        let mut text = String::new();
        for first in (0..=last).rev() {
            text.insert_str(0, &dense(lines[first]));
            if let Some(found) = several_lines.find(&text) {
                // The first part has the prompt before it, and a space.
                let before = found.start();
                let is_prompt = before > 0 && has_space_after(lines[first], before);
                return is_prompt.then_some(Rows { first, last });
            }
            // A masked secret can be longer than its mark.
            if text.len() > typed.len() + 1000 {
                break;
            }
        }
        None
    })
}

/// Whether a space follows the first `count` bytes that are not spaces.
fn has_space_after(line: &str, count: usize) -> bool {
    let mut seen = 0;
    for c in line.chars() {
        if seen == count {
            return c.is_whitespace();
        }
        if !c.is_whitespace() {
            seen += c.len_utf8();
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_output_of_the_command_is_taken() {
        let pane = "\
user1@host1 % make a
a
user1@host1 % make b                      right side
one

two
user1@host1 % trops log
table
user1@host1 % trops capture --last


";
        let of = |command, later: &[&str]| output_of(pane, command, later, 1);
        assert_eq!(of("trops log", &[]).unwrap(), "table\n");
        assert_eq!(of("make b", &["trops log"]).unwrap(), "one\n\ntwo\n");
        assert_eq!(of("make a", &["trops log", "make b"]).unwrap(), "a\n");
        assert_eq!(of("make c", &[]), None);
    }

    #[test]
    fn prompts_and_commands_with_several_lines() {
        let pane = "
~/app
$ for i in 1 2; do
> echo $i
> done
1
2

~/app
$ login --password hunter2 host1
welcome

~/app
$ trops capture --last
";
        let line = "for i in 1 2; do\necho $i\ndone";
        let login = "login --password [masked] host1";
        assert_eq!(output_of(pane, login, &[], 3).unwrap(), "welcome\n");
        assert_eq!(output_of(pane, line, &[login], 3).unwrap(), "1\n2\n");
    }

    #[test]
    fn long_commands_are_broken_by_the_shell() {
        let pane = "\
$ some-tool --first --second --thi
rd
$ some-tool --first --second --thi
 rd=hun
ter2 --x
output --thi rd
$ trops log
table
$ trops cap
ture --last
";
        let command = "some-tool --first --second --third=[masked] --x";
        let output = output_of(pane, command, &["trops log"], 1);
        assert_eq!(output.unwrap(), "output --thi rd\n");
        assert_eq!(
            output_of("$ a -p hun\nter2\n$ b", "a -p [masked]", &[], 1),
            None
        );
        // This is only the end of a word.
        assert_eq!(output_of(pane, "ble", &[], 1), None);
        assert_eq!(
            output_of(pane, "tool --first --second --third", &[], 1),
            None
        );
    }
}
