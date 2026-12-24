//! Hides secrets in text before it is written.
//!
//! Command lines, captured output and notes all go through [`mask`]. It looks
//! for common forms only, so it can miss a secret. Where a form is unclear, it
//! masks too much rather than too little.

use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

/// Shows where something was masked.
pub const MARK: &str = "[masked]";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Masked {
    pub text: String,
    /// How many values were masked in this call.
    pub count: u64,
}

/// Replaces every secret that is found with [`MARK`].
///
/// Pass the whole text, before any of it is cut off. A secret that was cut in
/// half may no longer be recognized.
pub fn mask(text: &str) -> Masked {
    let mut found = whole_secrets(text);
    found.extend(values_after_a_name(text));
    found.extend(values_after_a_tool(text));
    found.sort_by_key(|range| range.start);

    let mut masked = Masked {
        text: String::with_capacity(text.len()),
        count: 0,
    };
    let mut done = 0;
    let mut found = found.into_iter().peekable();
    while let Some(mut range) = found.next() {
        // Two rules can find the same secret, or parts of it.
        while let Some(next) = found.next_if(|next| next.start < range.end) {
            range.end = range.end.max(next.end);
        }
        masked.text.push_str(&text[done..range.start]);
        masked.text.push_str(MARK);
        masked.count += 1;
        done = range.end;
    }
    masked.text.push_str(&text[done..]);
    masked
}

/// Limits `\w`, `\s` and `\b` to ASCII. The tables for all languages take
/// several times longer to prepare, and this runs for every command.
fn regex(pattern: &str) -> Regex {
    let mut ascii = String::with_capacity(pattern.len() * 2);
    let mut in_brackets = false;
    let mut chars = pattern.chars();
    while let Some(char) = chars.next() {
        match char {
            '[' => in_brackets = true,
            ']' => in_brackets = false,
            '\\' => {
                let escaped = chars.next().unwrap_or_default();
                match (escaped, in_brackets) {
                    ('w', true) => ascii.push_str("[:word:]"),
                    ('w', false) => ascii.push_str("[[:word:]]"),
                    ('s', true) => ascii.push_str("[:space:]"),
                    ('s', false) => ascii.push_str("[[:space:]]"),
                    ('b' | 'B', _) => {
                        ascii.push_str("(?-u:\\");
                        ascii.push(escaped);
                        ascii.push(')');
                    }
                    _ => ascii.extend(['\\', escaped]),
                }
                continue;
            }
            _ => {}
        }
        ascii.push(char);
    }
    Regex::new(&ascii).expect("the pattern is fixed and covered by tests")
}

/// Secrets that can be recognized by their own form. The group is the secret.
fn whole_secrets(text: &str) -> Vec<Range<usize>> {
    static RULES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        [
            // A private key, also when it is written on one line with `\n`.
            r"(?s)(-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----.*?-----END [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----)",
            // A private key without its end.
            r"(-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----(?:(?:\s|\\[rn])+(?:[A-Za-z0-9+/=]{16,}|[A-Za-z-]+: [^\n]+))+(?:\s+[A-Za-z0-9+/=]{1,15}\s*\z)?)",
            // Tokens that start with a well-known prefix.
            r"\b(gh[opsur]_[A-Za-z0-9]{36,}|github_pat_[A-Za-z0-9_]{36,}|glpat-[\w-]{20,})",
            r"\b(xox[abeoprs]-[A-Za-z0-9-]{10,}|npm_[A-Za-z0-9]{36}|hf_[A-Za-z0-9]{30,})",
            r"\b((?:AKIA|ASIA)[A-Z0-9]{16}|AIza[\w-]{35}|[rs]k_(?:live|test)_\w{16,})\b",
            r"\b(sk-(?:[a-z]+[0-9]*-)*[A-Za-z0-9_]{20,}[\w-]*)",
            // A signed web token: three parts, the first one is JSON.
            r"\b(eyJ[\w-]{10,}\.[\w-]{10,}\.[\w-]*)",
            // A password hash, as in `/etc/shadow`.
            r"(\$(?:1|5|6|7|y|gy|2[abxy]|argon2\w+)\$[./A-Za-z0-9$=,+-]{20,})",
            // The password in `scheme://user:password@host`.
            r#"://[^\s/:@'"]*:([^\s/'"]+)@"#,
            // HTTP headers. The name of the scheme is kept.
            r#"(?i)\bauthorization["']?\s*[:=][ \t]*["']?(?:(?:basic|bearer|token|digest|negotiate|apikey)[ \t]+)?([^\s'"][^'"\r\n]*)"#,
            r"(?i)\bbearer[ \t]+([\w.~+/=-]*[0-9][\w.~+/=-]*)",
            r#"(?i)\b(?:set-)?cookie:[ \t]*([^\s'"=]+=[^'"\r\n]*)"#,
            // SQL: `IDENTIFIED BY '...'` and `PASSWORD '...'`.
            r"(?i)\b(?:identified[ \t]+by|password)[ \t]+'([^'\r\n]+)'",
        ]
        .map(regex)
        .into()
    });

    RULES
        .iter()
        .flat_map(|rule| rule.captures_iter(text))
        .filter_map(|captures| captures.get(1))
        .filter(|secret| !is_harmless(secret.as_str()))
        .map(|secret| secret.range())
        .collect()
}

/// Values such as `DB_PASSWORD=...`, `"token": "..."` and `--password ...`.
fn values_after_a_name(text: &str) -> Vec<Range<usize>> {
    static ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
        regex(r#"(?P<name>[\w.-]+)(?:\\?["'])?\]?[ \t]*(?P<sign>=>|:=|[=:])[ \t]*"#)
    });
    static OPTION: LazyLock<Regex> =
        LazyLock::new(|| regex(r"\B(?P<name>--?[A-Za-z][\w-]*)[ \t]+"));

    let mut found = values_after(&ASSIGNMENT, text, |captures| {
        let name = captures.name("name").expect("always in the pattern");
        let sign = &captures["sign"];
        let rest = &text[captures.get_match().end()..];
        // `token == other` compares, and `/etc/passwd: ...` is a path.
        let is_comparison = rest.starts_with('=');
        let is_other_text = sign == ":"
            && (text[..name.start()].ends_with('/') || is_message_or_setting(name.as_str(), rest));
        is_secret_name(name.as_str()) && !is_comparison && !is_other_text
    });
    found.extend(values_after(&OPTION, text, |captures| {
        let rest = &text[captures.get_match().end()..];
        // Without a value, the tool asks for the password.
        !rest.starts_with(['-', '|', '&', ';', '<', '>'])
            && !captures["name"].starts_with("--no-")
            && is_secret_name(&captures["name"])
    }));
    found
}

/// Values in places that only make sense for one tool.
fn values_after_a_tool(text: &str) -> Vec<Range<usize>> {
    static RULES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        [
            // With a space after `-p`, these ask for the password.
            r"\b(?:mysql|mariadb)[\w-]*[ \t](?:[^|;&\n]*?[ \t])?-p",
            r"\bsshpass[ \t]+(?:-\w+[ \t]+)*?-p[ \t]*",
            r"\blogin[ \t](?:[^|;&\n]*?[ \t])?-p[ \t]+",
            r"\bldap[a-z]+[ \t](?:[^|;&\n]*?[ \t])?-w[ \t]*",
            r"\bredis-cli[ \t](?:[^|;&\n]*?[ \t])?-a[ \t]+",
            r"\bipmitool[ \t](?:[^|;&\n]*?[ \t])?-P[ \t]*",
            r"-pass(?:in|out)?[ \t]+pass:",
            r#"\bcurl[ \t](?:[^|;&\n]*?[ \t])?(?:-u|-U|--user|--proxy-user)[ \t=]*["']?[^\s:'"]+:"#,
            // A line of a `.netrc` file.
            r"\blogin\s+\S+\s+password\s+",
        ]
        .map(regex)
        .into()
    });
    // `echo ... | sudo -S`, and the same for tools that set a password.
    static PIPED: LazyLock<Regex> = LazyLock::new(|| {
        regex(
            r#"\b(?:echo|printf)[ \t]+(?:-\w+[ \t]+)*("[^"\n]*"|'[^'\n]*'|[^\s|]+)[ \t]*\|[ \t]*(?:sudo[ \t]+(?:-\w+[ \t]+)*-\w*S\b|(?:sudo[ \t]+)?(?:ch)?passwd\b|[^|;\n]*--password-stdin\b)"#,
        )
    });

    let mut found: Vec<_> = RULES
        .iter()
        .flat_map(|rule| {
            values_after(rule, text, |captures| {
                let rest = &text[captures.get_match().end()..];
                !rest.starts_with(char::is_whitespace)
            })
        })
        .collect();
    found.extend(
        PIPED
            .captures_iter(text)
            .filter_map(|captures| value_at(text, captures.get(1)?.start())),
    );
    found
}

/// Finds the values that start where `rule` ends.
fn values_after(
    rule: &Regex,
    text: &str,
    accept: impl Fn(&regex::Captures) -> bool,
) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut position = 0;
    while let Some(captures) = rule.captures_at(text, position) {
        position = captures.get_match().end();
        if accept(&captures)
            && let Some(value) = value_at(text, position)
        {
            position = value.end;
            found.push(value);
        }
    }
    found
}

/// The value that starts at `start`, without its quotes.
fn value_at(text: &str, start: usize) -> Option<Range<usize>> {
    let rest = &text[start..];
    if rest.starts_with(MARK) {
        return None;
    }
    let quote = ["\\\"", "\\'", "\"", "'"]
        .into_iter()
        .find(|quote| rest.starts_with(quote));
    let value = quote
        .and_then(|quote| {
            let begin = start + quote.len();
            Some(begin..begin + quoted_length(&text[begin..], quote)?)
        })
        .unwrap_or_else(|| {
            let begin = start + quote.map_or(0, str::len);
            begin..begin + unquoted_length(&text[begin..])
        });

    let content = &text[value.clone()];
    // A shell does not replace variables inside single quotes.
    let is_literal = quote == Some("'") && content.starts_with('$');
    (is_literal || !is_harmless(content)).then_some(value)
}

/// The length up to the closing quote, if there is one on the same line.
fn quoted_length(text: &str, quote: &str) -> Option<usize> {
    let mut position = 0;
    loop {
        let rest = &text[position..];
        if rest.starts_with(quote) {
            // In a shell, `'\''` is a single quote inside single quotes.
            if quote != "'" || !rest.starts_with(r"'\''") {
                return Some(position);
            }
            position += r"'\''".len();
            continue;
        }
        let mut chars = rest.chars();
        let mut char = chars.next()?;
        position += char.len_utf8();
        if char == '\\' && quote == "\"" {
            char = chars.next()?;
            position += char.len_utf8();
        }
        if char == '\n' {
            return None;
        }
    }
}

fn unquoted_length(text: &str) -> usize {
    /// `&`, `;` and `,` can be part of a password. They end it only when
    /// something else clearly follows.
    static NEXT_FIELD: LazyLock<Regex> =
        LazyLock::new(|| regex(r#"\A.(?:\s|\z|["'&]|[\w.-]{1,64}[ \t]*[=:])"#));

    let mut end = text.len();
    let mut chars = text.char_indices().peekable();
    while let Some((index, char)) = chars.next() {
        let ends = match char {
            '\\' => {
                // An escaped space is part of the value, an escaped quote ends it.
                let quote_follows = matches!(chars.peek(), Some((_, '"' | '\'')));
                if !quote_follows {
                    chars.next_if(|(_, next)| *next != '\n');
                }
                quote_follows
            }
            '"' | '\'' | '`' => true,
            '&' | ';' | ',' => NEXT_FIELD.is_match(&text[index..]),
            _ => char.is_whitespace(),
        };
        if ends {
            end = index;
            break;
        }
    }
    // Leaves out a bracket that was opened before the value.
    let mut value = &text[..end];
    for (open, close) in [('(', ')'), ('{', '}'), ('[', ']')] {
        while value.ends_with(close) && value.matches(close).count() > value.matches(open).count() {
            value = &value[..value.len() - 1];
        }
    }
    value.len()
}

fn is_secret_name(name: &str) -> bool {
    const ENDINGS: [&str; 14] = [
        "password",
        "passwd",
        "passphrase",
        "passcode",
        "pwd",
        "secret",
        "token",
        "apikey",
        "accesskey",
        "secretkey",
        "privatekey",
        "authkey",
        "encryptionkey",
        "signingkey",
    ];

    // The current and the previous directory of a shell.
    if name == "PWD" || name == "OLDPWD" {
        return false;
    }
    let name = name
        .trim_start_matches('-')
        .trim_end_matches(|char: char| char.is_ascii_digit())
        .to_lowercase();
    let last_word = name.rsplit(['_', '-', '.']).next();
    let joined = name.replace(['_', '-', '.'], "");
    // Only as a word of its own, because of words such as "bypass".
    last_word == Some("pass") || ENDINGS.iter().any(|ending| joined.ends_with(ending))
}

/// Ordinary text that has the same form as `password: value`.
fn is_message_or_setting(name: &str, rest: &str) -> bool {
    // Only the start, because a line of captured output can be very long.
    let word_end = rest
        .char_indices()
        .take(64)
        .find(|(_, char)| char.is_whitespace())
        .map_or(rest.len(), |(index, _)| index);
    let (word, after) = rest.split_at(word_end);
    let more_words = after
        .trim_start_matches([' ', '\t'])
        .starts_with(|next: char| !next.is_whitespace());
    match name.to_ascii_lowercase().as_str() {
        // Messages from the `passwd` tool, and `/etc/nsswitch.conf`.
        "passwd" => more_words || matches!(word, "files" | "compat"),
        // A test summary, such as `pass: 12`.
        "pass" => word.len() < 64 && word.bytes().all(|byte| byte.is_ascii_digit()),
        _ => false,
    }
}

/// Values that say where a secret comes from, or that there is none.
fn is_harmless(value: &str) -> bool {
    static REFERENCE: LazyLock<Regex> =
        LazyLock::new(|| regex(r"\A(?:\$[A-Z_][A-Z0-9_]*|\$\{[A-Z_][A-Z0-9_]*\}|<[\w -]+>|\*+)\z"));

    value.is_empty()
        || value.starts_with(MARK)
        || value.starts_with("$(")
        || matches!(
            value.to_ascii_lowercase().as_str(),
            "true" | "false" | "null" | "none" | "yes" | "no"
        )
        || REFERENCE.is_match(value)
}
