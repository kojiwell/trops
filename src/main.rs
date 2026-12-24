use std::env;
use std::error::Error;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use trops::config::TropsDir;
use trops::root::Name;
use trops::setup::setup;

/// Record the commands you run and the files you change.
#[derive(Parser)]
#[command(name = "trops", version, arg_required_else_help = true)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Set up this host
    ///
    /// Creates the trops directory, which is $TROPS_DIR or
    /// ~/.local/share/trops. It is safe to run this again.
    Setup {
        /// Keep these records apart from the others of this host
        #[arg(long, value_name = "NAME")]
        workspace: Option<Name>,
    },
}

fn main() -> ExitCode {
    let result = match Cli::parse().command {
        Command::Setup { workspace } => run_setup(workspace),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("trops: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run_setup(workspace: Option<Name>) -> Result<(), Box<dyn Error>> {
    let dir = TropsDir::from_env(env::var_os("TROPS_DIR"), env::var_os("HOME"))?;
    let done = setup(&dir, workspace)?;
    if done.is_new {
        println!("trops is set up.");
    } else {
        println!("trops was already set up.");
    }
    println!("  Directory: {}", dir.path().display());
    println!("  Records:   {}", done.root.folder());
    Ok(())
}
