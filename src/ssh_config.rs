//! Whether the user wants SSH to pass on the session and its tags.
//!
//! Many systems tell SSH to pass on all of `LC_*`. The user has not decided that,
//! so only the name `LC_TROPS` in the user's own files counts.

use std::fs;
use std::path::Path;

use crate::command_line::existing;
use crate::passed_on::VARIABLE;

/// As in SSH, so that files which include each other come to an end.
const MAX_DEPTH: usize = 16;

/// Whether `~/.ssh/config`, or a file that it includes, has a `SendEnv` with
/// `LC_TROPS`. It does not matter for which hosts. A file that cannot be read
/// does not have it.
pub fn passes_on(home: &Path) -> bool {
    has_name(home, &home.join(".ssh/config"), 0)
}

fn has_name(home: &Path, file: &Path, depth: usize) -> bool {
    // Anything else, such as a pipe, could keep the shell waiting.
    if depth > MAX_DEPTH || !file.is_file() {
        return false;
    }
    let Ok(text) = fs::read(file) else {
        return false;
    };
    String::from_utf8_lossy(&text).lines().any(|line| {
        let (keyword, values) = split(line);
        match keyword.to_ascii_lowercase().as_str() {
            "sendenv" => values.iter().any(|name| name == VARIABLE),
            "include" => values.iter().any(|pattern| {
                let pattern = match pattern.strip_prefix("~/") {
                    Some(rest) => home.join(rest),
                    None => home.join(".ssh").join(pattern),
                };
                let files = existing(&pattern.to_string_lossy(), home);
                let mut files = files.iter().map(Path::new);
                files.any(|file| has_name(home, file, depth + 1))
            }),
            _ => false,
        }
    })
}

/// The keyword of a line and its values, without a comment.
fn split(line: &str) -> (&str, Vec<String>) {
    let line = line.trim();
    let end = line.find(|c: char| c.is_whitespace() || c == '=');
    let (keyword, rest) = line.split_at(end.unwrap_or(line.len()));
    let rest = rest.trim_start();
    let rest = rest.strip_prefix('=').unwrap_or(rest);

    let mut values = Vec::new();
    let mut letters = rest.chars().peekable();
    loop {
        while letters.next_if(|c| c.is_whitespace()).is_some() {}
        if matches!(letters.peek(), None | Some('#')) {
            return (keyword, values);
        }
        let (mut value, mut quote) = (String::new(), None);
        while let Some(c) = letters.next_if(|c| quote.is_some() || !c.is_whitespace()) {
            match quote {
                Some(end) if c == end => quote = None,
                None if c == '"' || c == '\'' => quote = Some(c),
                _ => value.push(c),
            }
        }
        values.push(value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn passes_on_with(files: &[(&str, &str)]) -> bool {
        let home = tempfile::TempDir::new().unwrap();
        for (name, text) in files {
            let path = home.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        passes_on(home.path())
    }

    #[test]
    fn the_name_itself_counts() {
        for text in [
            "SendEnv LC_TROPS",
            "Host *\n\tsendenv LANG LC_TROPS # for trops\n",
            "SENDENV=LC_TROPS",
            "SendEnv = \"LC_TROPS\"\r\n",
            "SendEnv LC_* LC_TROPS",
        ] {
            assert!(passes_on_with(&[(".ssh/config", text)]), "{text:?}");
        }
    }

    #[test]
    fn nothing_else_counts() {
        for text in [
            "",
            "SendEnv",
            "SendEnv LANG LC_*",
            "SendEnv *",
            "# SendEnv LC_TROPS",
            "#SendEnv LC_TROPS",
            "SendEnv LANG # LC_TROPS",
            "SendEnv -LC_TROPS",
            "SendEnv LC_TROPS2 lc_trops",
            "SetEnv LC_TROPS=",
            "SetEnv LC_TROPS",
        ] {
            assert!(!passes_on_with(&[(".ssh/config", text)]), "{text:?}");
        }
        assert!(!passes_on_with(&[]));
        assert!(!passes_on_with(&[(".ssh/config/a", "SendEnv LC_TROPS")]));
    }

    #[test]
    fn included_files() {
        let line = "SendEnv LC_TROPS";
        for (include, file) in [
            ("Include more", ".ssh/more"),
            ("Include other conf.d/*.conf", ".ssh/conf.d/a.conf"),
            ("include ~/dot/ssh", "dot/ssh"),
        ] {
            assert!(
                passes_on_with(&[(".ssh/config", include), (file, line)]),
                "{include}"
            );
        }
        let not_included = [(".ssh/config", "Include *.conf"), (".ssh/more", line)];
        assert!(!passes_on_with(&not_included));
        // It ends.
        assert!(!passes_on_with(&[(".ssh/config", "Include config")]));
    }
}
