use clap::Parser;

/// Record the commands you run and the files you change.
#[derive(Parser)]
#[command(name = "trops", version, arg_required_else_help = true)]
struct Cli {}

fn main() {
    Cli::parse();
}
