//! Runs the built program the way a user would.

use std::process::{Command, Output};

fn trops(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_trops"))
        .args(args)
        .output()
        .expect("trops should start")
}

#[test]
fn version_shows_name_and_version() {
    let output = trops(&["--version"]);

    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        format!("trops {}\n", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn help_describes_the_program() {
    let output = trops(&["--help"]);
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert!(output.status.success());
    assert!(stdout.contains("Record the commands you run"), "{stdout}");
    assert!(stdout.contains("Usage: trops"), "{stdout}");
}

#[test]
fn no_arguments_shows_the_help() {
    let output = trops(&[]);

    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Usage: trops"));
}

#[test]
fn unknown_command_fails() {
    let output = trops(&["no-such-command"]);

    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("no-such-command"));
}
