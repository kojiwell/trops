//! The messages of the commits with recorded files.
//!
//! An example is `Record /etc/hosts`, an empty line, and `Tags: owner/app#12`.
//! Many Git servers link such a commit to the issue. They also close an issue
//! if a word such as `fixes` stands in front of it, which must never happen
//! because of a tag or the name of a file.

use std::cmp::Reverse;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

/// For a file whose name must not be in the message.
pub const WITHOUT_NAME: &str = "Record a file";

const RECORD: &str = "Record ";
const TAGS: &str = "\n\nTags: ";

/// More does not help anyone, and Git gets the message as an argument.
const MAX_TAGS_BYTES: usize = 1000;

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("the pattern is valid")
}

/// A word that closes or opens an issue, in front of something that a server
/// could take for one. This covers more than what the documentation of
/// common servers describes: they need a space after the word.
static CLOSES: LazyLock<Regex> = LazyLock::new(|| {
    let number = r"[#!&]\d";
    let words = "clos(?:e[sd]?|ing)|fix(?:e[sd]|ing)?|resolv(?:e[sd]?|ing)\
                 |implement(?:s|ed|ing)?|reopen(?:s|ed|ing)?";
    let issue = r"(?:[\w.-]+(?:/[\w.-]+)*)?[#!&]\d|https?://|[a-z][a-z0-9_]*-\d";
    regex(&format!(
        r#"(?i)(?:^|[^a-z0-9_])(?:{words})(?:{number}|[\s:,]+(?:issues?[\s:]+)?[(\["'<]*(?:{issue}))"#
    ))
});

/// What could be an issue. It may also be something else.
static ISSUE: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)[#!&]\d|://|[a-z][a-z0-9_]*-\d"));

/// Such as `owner/app#12`. A word in the name of a repository means nothing.
static IN_REPOSITORY: LazyLock<Regex> = LazyLock::new(|| regex(r"^[\w.-]+(?:/[\w.-]+)+[#!&]\d+$"));

/// Behind the key of an issue, `#done` is an instruction for Jira.
static KEY: LazyLock<Regex> = LazyLock::new(|| regex(r"[A-Z][A-Z0-9_]+-\d"));
static INSTRUCTION: LazyLock<Regex> = LazyLock::new(|| regex(r"^#\p{L}"));

/// Whoever has this name would get a message for each commit.
static MENTION: LazyLock<Regex> = LazyLock::new(|| regex(r"(?:^|\W)@\w"));

/// The message for a commit with these files.
pub fn new(files: &[&Path], tags: &[String]) -> String {
    let mut message = match files {
        [path] => name_of(path),
        _ => format!("{RECORD}{} files", files.len()),
    };
    // What the servers can read as an issue comes first. Then no other tag
    // stands in front of it.
    let mut tags: Vec<&String> = tags.iter().collect();
    tags.sort_by_key(|tag| Reverse(ISSUE.is_match(tag) && !CLOSES.is_match(&format!("{tag} #1"))));

    let start = message.len();
    let mut checked = message.clone();
    for tag in tags {
        let separator = if message.len() == start { TAGS } else { ", " };
        let harmless = match IN_REPOSITORY.is_match(tag) {
            true => "owner/app#1",
            false => tag,
        };
        let next = format!("{checked}{separator}{harmless}");
        if CLOSES.is_match(&next)
            || MENTION.is_match(tag)
            || (INSTRUCTION.is_match(tag) && KEY.is_match(&checked))
            || message.len() + separator.len() + tag.len() > start + MAX_TAGS_BYTES
        {
            continue;
        }
        checked = next;
        message.extend([separator, tag]);
    }
    message
}

fn name_of(path: &Path) -> String {
    let message = format!("{RECORD}{}", path.display());
    // Git changes empty lines, and spaces at the end.
    let is_odd = message.contains(char::is_control) || message.ends_with(char::is_whitespace);
    match is_odd || CLOSES.is_match(&message) {
        true => WITHOUT_NAME.to_owned(),
        false => message,
    }
}

/// The path in a message, as it can be with and without the tags. Versions up
/// to 1.0.0-alpha.9 wrote no tags, but any path, also one with line breaks.
pub fn paths(message: &str) -> Option<[&str; 2]> {
    let whole = message.trim_end().strip_prefix(RECORD)?;
    if !whole.starts_with('/') {
        return None;
    }
    let without_tags = match whole.rsplit_once(TAGS) {
        Some((path, tags)) if !tags.contains('\n') => path,
        _ => whole,
    };
    Some([whole, without_tags])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(path: &str, tags: &[&str]) -> String {
        let tags: Vec<String> = tags.iter().map(|tag| (*tag).to_owned()).collect();
        new(&[Path::new(path)], &tags)
    }

    #[test]
    fn a_file_and_its_tags() {
        assert_eq!(message("/etc/hosts", &[]), "Record /etc/hosts");
        for tag in [
            "#12",
            "app#12",
            "owner/app#12",
            "me/auto-fix#12",
            "PROJ-1",
            "FIX-12",
            "https://host1/owner/app/issues/12",
            "hotfix#12",
            "fix",
            "#done",
            "user1@host1",
            "漢字",
        ] {
            assert_eq!(
                message("/etc/hosts", &[tag]),
                format!("Record /etc/hosts\n\nTags: {tag}")
            );
        }
        let files = [Path::new("/a"), Path::new("/b")];
        let tags = ["#12".to_owned(), "b".to_owned()];
        assert_eq!(new(&files, &tags), "Record 2 files\n\nTags: #12, b");
    }

    #[test]
    fn issues_come_first() {
        let tags = ["fix", "#12", "b", "owner/app#13", "PROJ-1/fix", "a"];
        assert_eq!(
            message("/x/fix", &tags),
            "Record /x/fix\n\nTags: #12, owner/app#13, fix, b, PROJ-1/fix, a"
        );
    }

    #[test]
    fn tags_that_would_do_something_are_left_out() {
        for tag in ["fix:#12", "Fixes#12", "x/closes:owner/app#12", "@user1"] {
            assert_eq!(message("/f", &[tag, "b"]), "Record /f\n\nTags: b", "{tag}");
        }
        assert_eq!(message("/f", &["fix:#12"]), "Record /f");
        assert_eq!(
            message("/f", &["#done", "PROJ-1"]),
            "Record /f\n\nTags: PROJ-1"
        );
        let long = "a".repeat(MAX_TAGS_BYTES);
        assert_eq!(message("/f", &[&long, "b"]), "Record /f\n\nTags: b");
    }

    #[test]
    fn a_path_that_would_do_something_is_left_out() {
        for path in [
            "/x/fixes #12",
            "/x/a\n\nfixes #12",
            "/x/Closing: issue owner/app#12",
            "/x/a\nb",
            "/x/a\n\nTags: b",
            "/x/a ",
        ] {
            assert_eq!(
                message(path, &["#1"]),
                "Record a file\n\nTags: #1",
                "{path:?}"
            );
        }
        for path in [
            "/x/fix-app#12",
            "/x/a b",
            "/x/fixtures #12",
            "/x/fix/PROJ-1",
        ] {
            assert_eq!(message(path, &[]), format!("Record {path}"));
        }
    }

    /// The patterns that the servers describe or use.
    #[test]
    fn no_combination_closes_an_issue() {
        let github =
            r"(?i)\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?):?\s*(?:[\w.-]+/[\w.-]+)?#\d+";
        let issue = r"(?:[\w./-]*[#&]\d+|https?://\S+)";
        let with_lists = format!(
            r"\b((?:[Cc]los(?:e[sd]?|ing)|\b[Ff]ix(?:e[sd]|ing)?|\b[Rr]esolv(?:e[sd]?|ing)|\b[Ii]mplement(?:s|ed|ing)?)(:?) +(?:(?:issues? +)?{issue}(?:(?: *,? +and +| *,? *)?)|([A-Z][A-Z0-9_]+-\d+))+)"
        );
        let any_case = r"(?i)(?:\s|^|\(|\[)(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?|reopen(?:s|ed)?):? \S*(?:[#!]\d|://)";
        let jira = r"(?s)[A-Z][A-Z0-9_]+-\d+.*\s#[a-z]";
        let servers = [github, &with_lists, any_case, jira].map(regex);
        for bad in ["fix #12", "Closes: owner/app#12", "resolves #1, #2"] {
            assert!(
                servers[..3].iter().all(|server| server.is_match(bad)),
                "{bad}"
            );
        }
        assert!(servers[3].is_match("PROJ-1 #close"));

        let tags = [
            "fix",
            "Closes",
            "resolved:",
            "implementing",
            "(fix",
            "x/fix",
            "fix:",
            "#12",
            "!12",
            "owner/app#12",
            "fix/app#12",
            "https://host1/a/1",
            "PROJ-1",
            "fix:#12",
            "fixes#12",
            "#12/fix",
            "#close",
            "issue",
            "and",
            "Tags:",
            "b",
        ];
        let paths = [
            "/a",
            "/fix",
            "/a fix",
            "/a fixes:",
            "/a\nfix",
            "/a closes #12",
            "/PROJ-1",
            "/fix\n\n#12",
            "/fix issue",
            "/a resolves issues #12",
        ];
        for path in paths {
            for one in tags {
                for two in tags {
                    for three in tags {
                        let message = message(path, &[one, two, three]);
                        for server in &servers {
                            assert!(!server.is_match(&message), "{server}: {message:?}");
                        }
                        // Ordinary issues are always there.
                        for tag in ["#12", "owner/app#12", "PROJ-1"] {
                            let is_there = message.contains(&format!(" {tag}"));
                            assert!(is_there || ![one, two, three].contains(&tag), "{message:?}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_path_in_a_message() {
        assert_eq!(paths("Record /a\n"), Some(["/a", "/a"]));
        let both = ["/a\n\nTags: b, c", "/a"];
        assert_eq!(paths("Record /a\n\nTags: b, c\n"), Some(both));
        let both = ["/a\n\nTags: b\n/c", "/a\n\nTags: b\n/c"];
        assert_eq!(paths("Record /a\n\nTags: b\n/c"), Some(both));
        for other in [
            "Record 2 files\n\nTags: b",
            "Record a file",
            "Record the logs",
        ] {
            assert_eq!(paths(other), None);
        }
    }
}
