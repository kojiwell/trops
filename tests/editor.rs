//! Files that are saved inside Vim, with the setup in `integrations/vim`.

mod common;

use std::fs;
use std::path::PathBuf;

use common::{Host, SHELLS, TROPS, assert_contains};
use trops::record::Details;

fn setup() -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("integrations/vim/trops.vim");
    path.display().to_string()
}

/// Runs lines in a shell where Vim has the setup.
fn shell(host: &Host, shell: &str, lines: &str) -> common::Run {
    let bin = PathBuf::from(TROPS).parent().unwrap().display().to_string();
    let path = format!("{bin}:{}", std::env::var("PATH").unwrap());
    let vimrc = format!("source {}\n", setup());
    fs::write(host.home.path().join(".vimrc"), vimrc).unwrap();
    host.shell_with(shell, &[("PATH", &path), ("TERM", "dumb")], lines)
}

/// The changed files: name, change, and whether it belongs to a command.
fn files(host: &Host) -> Vec<(String, String, bool)> {
    let log = host.logs().remove(0);
    log.iter()
        .filter_map(|record| match &record.details {
            Details::File(file) => {
                let name = file.path.rsplit('/').next().unwrap().to_owned();
                Some((name, file.change.to_string(), file.of.is_some()))
            }
            _ => None,
        })
        .collect()
}

fn file(name: &str, change: &str, of: bool) -> (String, String, bool) {
    (name.to_owned(), change.to_owned(), of)
}

/// Vim without a screen, with the commands of the user's own setup.
const VIM: &str = "vim -N -u ~/.vimrc -i NONE -es";

#[test]
fn files_that_were_opened_inside_the_editor() {
    for name in SHELLS {
        let host = Host::new();
        fs::write(host.home.path().join("old"), "a\n").unwrap();
        fs::write(host.home.path().join("named"), "a\n").unwrap();
        let run = shell(
            &host,
            name,
            &format!(
                "trops on\n\
                 {VIM} -c 'e old' -c 's/a/b/' -c 'w' -c 's/b/c/' -c 'wq'\n\
                 {VIM} -c 'e it'\"'\"'s\\ new' -c 'normal ihello' -c 'wq'\n\
                 {VIM} -c 's/a/b/' -c 'w' -c 'e old' -c 's/c/d/' -c 'wq' named\n\
                 {VIM} -c 'normal ihello' -c 'wq' created"
            ),
        );
        assert_eq!(
            files(&host),
            [
                file("old", "modified", false),
                file("old", "modified", false),
                file("it's new", "created", false),
                // Saved while the command that names the other one still ran.
                file("old", "modified", false),
                file("named", "modified", true),
                file("created", "created", true),
            ],
            "{name}: {}",
            run.err
        );
        let log = host.command(TROPS).args(["log", "old", "--diff"]).output();
        let log = String::from_utf8(log.unwrap().stdout).unwrap();
        assert_contains(&log, "-b\n+c\n");
    }
}

#[test]
fn a_problem_does_not_stop_the_editor() {
    let host = Host::new();
    let edit =
        |text: &str| format!("{VIM} -c 'redir! >messages' -c 'e f' -c 'normal i{text}' -c 'wq'");
    let read = || fs::read_to_string(host.home.path().join("f")).unwrap();
    let messages = || fs::read_to_string(host.home.path().join("messages")).unwrap();
    // Not on.
    shell(&host, "zsh", &edit("1"));
    assert_eq!(read(), "1\n");
    assert!(!messages().contains("trops"), "{}", messages());
    // A session that is not there.
    shell(
        &host,
        "zsh",
        &format!("export TROPS_SESSION=nothere1\n{}", edit("2")),
    );
    assert_eq!(read(), "21\n");
    assert_contains(&messages(), "trops did not record this file");
    // Not installed.
    shell(
        &host,
        "zsh",
        &format!("trops on\nPATH=/usr/bin:/bin\n{}", edit("3")),
    );
    assert_eq!(read(), "321\n");
    assert_eq!(files(&host), []);
}
