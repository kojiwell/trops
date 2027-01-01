//! The setup for a shell, printed by `trops shell-init`.

use std::path::Path;

use crate::command_line;
use crate::git;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Shell {
    Zsh,
    Bash,
}

/// The setup passes on in this variable which one it is.
pub const SETUP: &str = "TROPS_SHELL_SETUP";

/// The code that a shell runs at its start. `program` is the path of trops, so
/// that another program called `trops` is not started by mistake.
pub fn init(shell: Shell, program: &Path) -> String {
    let program = program.to_string_lossy().replace('\'', r"'\''");
    template(shell)
        .replace("@SETUP@", &id(shell))
        .replace("@TROPS@", &format!("'{program}'"))
}

fn template(shell: Shell) -> String {
    let hooks = match shell {
        Shell::Zsh => include_str!("shell/zsh.sh"),
        Shell::Bash => include_str!("shell/bash.sh"),
    };
    include_str!("shell/common.sh")
        .replace("@HOOKS@", hooks)
        .replace("@HARMLESS@", &command_line::harmless_pattern())
}

/// Made from the content, so it stays the same if an update does not change the
/// setup.
fn id(shell: Shell) -> String {
    git::blob_id(template(shell).as_bytes())[..12].to_owned()
}

/// Whether this is what the setup of this version says about itself. A shell
/// keeps the one from its start, also after an update of trops.
pub fn is_current(setup: &str) -> bool {
    [Shell::Zsh, Shell::Bash]
        .into_iter()
        .any(|shell| setup == id(shell))
}
