//! The setup for a shell, printed by `trops shell-init`.

use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Shell {
    Zsh,
    Bash,
}

/// The code that a shell runs at its start. `program` is the path of trops, so
/// that another program called `trops` is not started by mistake.
pub fn init(shell: Shell, program: &Path) -> String {
    let program = program.to_string_lossy().replace('\'', r"'\''");
    let hooks = match shell {
        Shell::Zsh => include_str!("shell/zsh.sh"),
        Shell::Bash => include_str!("shell/bash.sh"),
    };
    include_str!("shell/common.sh")
        .replace("@HOOKS@", hooks)
        .replace("@TROPS@", &format!("'{program}'"))
}
