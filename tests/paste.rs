//! Several lines that are pasted at once. Bash runs all of them before it shows
//! the next prompt.

mod common;

use common::{Host, assert_contains, commands, lines, terminal};
use trops::record::Details;

/// The lines that were recorded, with their exit codes.
fn recorded(host: &Host) -> Vec<(String, i32)> {
    let commands = commands(host).into_iter();
    commands.map(|c| (c.command, c.exit)).collect()
}

#[test]
fn every_command_is_recorded() {
    let host = Host::new();
    let mut screen = terminal(&host, "bash");
    let shown = screen.paste(
        "mkdir sub
cd sub
trops capture -- echo kept
(exit 3)
echo \"code=$?\"
echo three >> p.txt
for i in 1 2; do
echo $i
done
cat <<END >q.txt
text
END

echo ']a-z' [^ab] / \"q\" \\\\
# a comment
sleep 0.3
false
# the end",
    );
    // The commands see the exit code of the one before, as without trops.
    assert_contains(&shown, "code=3");

    let expected = [
        ("mkdir sub", 0),
        ("cd sub", 0),
        ("trops capture -- echo kept", 0),
        ("(exit 3)", 3),
        ("echo \"code=$?\"", 0),
        ("echo three >> p.txt", 0),
        ("for i in 1 2; do echo $i; done", 0),
        ("cat <<END >q.txt\ntext\nEND", 0),
        (r#"echo ']a-z' [^ab] / "q" \\"#, 0),
        ("sleep 0.3", 0),
        ("false", 1),
    ];
    let found = recorded(&host);
    let found: Vec<_> = found.iter().map(|(l, code)| (l.as_str(), *code)).collect();
    assert_eq!(found, expected, "{shown}");
    let commands = commands(&host);
    let is_in_sub = |index: usize| commands[index].cwd.ends_with("/sub");
    assert!(!is_in_sub(1) && is_in_sub(2) && is_in_sub(10));
    // Each has its own duration.
    assert!(commands[9].ms.unwrap() >= 300);
    assert!(commands[10].ms.unwrap() < 300);

    // Files and output belong to their own command.
    let log = host.logs().remove(0);
    let line = |id| {
        let record = log.iter().find(|record| Some(&record.id) == id).unwrap();
        match &record.details {
            Details::Command(command) => command.command.clone(),
            other => panic!("not a command: {other:?}"),
        }
    };
    let belongs: Vec<_> = log
        .iter()
        .filter_map(|record| match &record.details {
            Details::File(file) => Some(line(file.of.as_ref())),
            Details::Output(output) => Some(line(Some(&output.of))),
            _ => None,
        })
        .collect();
    assert_eq!(
        belongs,
        [
            "trops capture -- echo kept",
            "echo three >> p.txt",
            "cat <<END >q.txt\ntext\nEND"
        ]
    );
}

#[test]
fn trops_off_and_on_in_the_middle() {
    let host = Host::new();
    let mut screen = terminal(&host, "bash");
    screen.paste("echo a\ntrops off\necho hidden\ntrops on\necho b\necho c");
    // The last command ends the shell, so there is no other prompt.
    screen.type_keys("\x1b[200~echo d\nexec true\x1b[201~\r");
    screen.child.wait().unwrap();

    let mut found: Vec<Vec<String>> = host.logs().into_iter().map(names).collect();
    found.sort();
    assert_eq!(found, [vec!["echo a"], vec!["echo b", "echo c", "echo d"]]);
}

fn names(log: Vec<trops::record::Record>) -> Vec<String> {
    let commands = log.into_iter().filter_map(|record| match record.details {
        Details::Command(command) => Some(command.command),
        _ => None,
    });
    commands.collect()
}

#[test]
fn the_history_is_as_without_trops() {
    for (setting, is_hidden, kept) in [
        ("ignoreboth", true, "a,b,c,b"),
        ("ignorespace", true, "a,a,a,b,b,c,b,b"),
        ("ignoredups", false, "a, h,a,b,c,b"),
        ("", false, "a,a, h,a,b,b,c,b,b"),
    ] {
        let host = Host::new();
        let mut screen = terminal(&host, "bash");
        // The functions only make the lines short.
        screen.paste(&format!("a() {{ :; }}; b() {{ :; }}; c() {{ :; }}; h() {{ :; }}; trops off; history -c; HISTCONTROL={setting}"));
        screen.paste("trops on");
        screen.paste("a");
        screen.paste("a\n h\na\nb\nb\nc\nb");
        screen.paste("b");
        let raw = screen.paste("trops off; history");

        let shown: Vec<&str> = raw
            .lines()
            .filter_map(|line| line.trim_start().split_once("  "))
            .filter(|(number, _)| number.parse::<u32>().is_ok())
            .map(|(_, line)| line.trim_end())
            .filter(|line| !line.contains("trops"))
            .collect();
        assert_eq!(shown.join(","), kept, "{setting}: {raw:?}");
        let all = host.logs().into_iter().map(names).max_by_key(Vec::len);
        let expected = if is_hidden {
            "a,a,a,b,b,c,b,b"
        } else {
            "a,a, h,a,b,b,c,b,b"
        };
        assert_eq!(all.unwrap().join(","), expected, "{setting}");
    }
}

/// Bash only tells the exit code of the error then.
#[test]
fn a_syntax_error_after_a_command() {
    let host = Host::new();
    let mut screen = terminal(&host, "bash");
    let shown = screen.paste("(exit 4)\n)\necho next\n(exit 5)\n# comment\n)");
    let message = "trops: the exit code of this command is not known";
    assert_eq!(shown.matches(message).count(), 2, "{shown}");
    let shown = screen.paste("(exit 2)\n# comment\n(exit 2)");
    assert!(!shown.contains(message), "{shown}");
    let expected = ["(exit 4)", "echo next", "(exit 5)", "(exit 2)", "(exit 2)"];
    assert_eq!(lines(&host), expected);
}

#[test]
fn ctrl_c_stops_one_command() {
    let host = Host::new();
    let mut screen = terminal(&host, "bash");
    // With `exec`, because `sh` can miss Ctrl-C while it starts a program.
    screen.type_keys("\x1b[200~echo a\nsh -c 'echo wait''ing; exec sleep 20'\necho b\x1b[201~\r");
    screen.wait_for("waiting");
    screen.type_keys("\x03");
    screen.wait_for("ready> ");
    let codes: Vec<i32> = recorded(&host).into_iter().map(|(_, code)| code).collect();
    assert_eq!(codes, [0, 130, 0]);
}

/// zsh runs the lines as one command, and tells the exit code of the last one.
#[test]
fn zsh_records_the_lines_together() {
    let host = Host::new();
    let mut screen = terminal(&host, "zsh");
    screen.paste("echo a\necho three >> p.txt\ntrops capture -- echo kept\nfalse");
    let text = "echo a\necho three >> p.txt\ntrops capture -- echo kept\nfalse";
    assert_eq!(recorded(&host), [(text.to_owned(), 1)]);
    let log = host.logs().remove(0);
    let has = |is: fn(&Details) -> bool| log.iter().any(|record| is(&record.details));
    assert!(has(|details| matches!(details, Details::File(_))));
    assert!(has(|details| matches!(details, Details::Output(_))));
}
