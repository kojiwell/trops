use std::env;
use std::error::Error;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use jiff::tz::TimeZone;
use trops::add::add;
use trops::changes::{Changes, answer_look};
use trops::config::TropsDir;
use trops::record::{self, Actor, Change, SessionId, Target};
use trops::root::Name;
use trops::shell::Shell;
use trops::table::{Style, table};
use trops::tags::{self, TagName};
use trops::view::{self, Filter};
use trops::{history, session, setup, shell};

/// Record the commands you run and the files you change.
#[derive(Parser)]
#[command(name = "trops", version, arg_required_else_help = true)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Start recording in this shell (alias: ontrops)
    On {
        /// Use the records of this workspace
        workspace: Option<Name>,
        /// Used by the shell setup: start a session and print its ID
        #[arg(long, hide = true)]
        print_session: bool,
    },
    /// Stop recording in this shell (alias: offtrops)
    Off,
    /// Show the work of this session as a table
    ///
    /// If trops is not on in this shell, shows the session that started last.
    /// Small commands such as ls are left out.
    Log {
        /// Show small commands too, and the ID of each record
        #[arg(long)]
        all: bool,
    },
    /// Tag the work from now on
    ///
    /// Without a tag, shows the tags that are set. New tags replace the ones
    /// that were set before.
    Tag {
        /// For example an issue or task ID, such as 'app#12'
        #[arg(value_name = "TAG")]
        tags: Vec<TagName>,
        /// Remove the tags
        #[arg(long, conflicts_with_all = ["tags", "id"])]
        clear: bool,
        /// Tag an earlier record or session instead
        #[arg(long, requires = "tags")]
        id: Option<Target>,
    },
    /// Record files now
    ///
    /// Use this for files that changed without being named on a command line,
    /// for example by a script.
    Add {
        #[arg(value_name = "FILE", required = true)]
        files: Vec<PathBuf>,
    },
    /// Set up this host
    ///
    /// Creates the trops directory, which is $TROPS_DIR or
    /// ~/.local/share/trops. It is safe to run this again.
    Setup {
        /// Keep these records apart from the others of this host
        #[arg(long, value_name = "NAME")]
        workspace: Option<Name>,
    },
    /// Print the shell setup
    ///
    /// For zsh, add this line to ~/.zshrc: eval "$(trops shell-init zsh)".
    /// For bash, add this line to ~/.bashrc: eval "$(trops shell-init bash)".
    ShellInit { shell: Shell },
    /// Used by the shell setup: record the command line from the input
    #[command(hide = true)]
    RecordShell {
        #[arg(long)]
        session: SessionId,
        #[arg(long)]
        cwd: String,
        #[arg(long)]
        exit: i32,
        #[arg(long)]
        ms: u64,
    },
    /// Used by the shell setup: keep the files that the command line from the
    /// input names, as they are before it runs
    #[command(hide = true)]
    BeforeShell {
        #[arg(long)]
        session: SessionId,
        #[arg(long)]
        cwd: PathBuf,
    },
    /// Used by trops itself, through sudo: read the files listed in the input
    #[command(hide = true)]
    Look {
        #[arg(long)]
        trops_dir: OsString,
        #[arg(long)]
        home: Option<PathBuf>,
    },
}

fn main() -> ExitCode {
    match run(Cli::parse().command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("trops: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: Command) -> Result<(), Box<dyn Error>> {
    match command {
        Command::On {
            workspace,
            print_session: true,
        } => println!("{}", session::start(&trops_dir()?, workspace)?),
        // A program cannot change the shell that started it, so these two are
        // handled by the shell setup.
        Command::On { .. } | Command::Off => {
            return Err(
                "this shell is not set up. Run: eval \"$(trops shell-init zsh)\", or bash instead of zsh"
                    .into(),
            );
        }
        Command::Tag {
            tags,
            id: Some(target),
            ..
        } => {
            let record = tags::add_to(&trops_dir()?, current_session()?, target, tags)?;
            println!("Tagged in record {record}.");
        }
        Command::Tag { tags, clear, .. } => {
            let dir = trops_dir()?;
            let session = required_session()?;
            if clear || !tags.is_empty() {
                tags::set(&dir, &session, tags)?;
            }
            match tags::current(&dir, &session)?.as_slice() {
                [] => println!("No tags are set."),
                tags => println!("Tags: {}", tags.join(", ")),
            }
        }
        Command::Add { files } => run_add(&files)?,
        Command::Log { all } => run_log(all)?,
        Command::Setup { workspace } => run_setup(workspace)?,
        Command::RecordShell {
            session,
            cwd,
            exit,
            ms,
        } => {
            let line = read_line()?;
            let command = record::Command {
                cwd: cwd.clone(),
                command: line.clone(),
                exit,
                ms,
            };
            let dir = trops_dir()?;
            let id = session::record_command(&dir, session.clone(), Actor::Human, command)?;
            changes(&dir, &session).after(&line, Path::new(&cwd), exit, &Actor::Human, &id)?;
        }
        Command::BeforeShell { session, cwd } => {
            changes(&trops_dir()?, &session).before(&read_line()?, &cwd)?;
        }
        Command::Look { trops_dir, home } => {
            let dir = TropsDir::from_env(Some(trops_dir), None)?;
            answer_look(&dir, home.as_deref(), std::io::stdin(), std::io::stdout())?;
        }
        Command::ShellInit { shell } => print!("{}", shell::init(shell, &env::current_exe()?)),
    }
    Ok(())
}

fn read_line() -> std::io::Result<String> {
    let mut line = Vec::new();
    std::io::stdin().read_to_end(&mut line)?;
    Ok(String::from_utf8_lossy(&line).into_owned())
}

fn changes<'a>(dir: &'a TropsDir, session: &'a SessionId) -> Changes<'a> {
    let home = home();
    Changes { dir, session, home }
}

fn home() -> Option<PathBuf> {
    env::var_os("HOME").map(PathBuf::from)
}

/// The session of the shell that started this program.
fn current_session() -> Result<Option<SessionId>, Box<dyn Error>> {
    match env::var("TROPS_SESSION") {
        Ok(id) if !id.is_empty() => Ok(Some(id.parse()?)),
        _ => Ok(None),
    }
}

fn required_session() -> Result<SessionId, Box<dyn Error>> {
    Ok(current_session()?.ok_or("not on in this shell. Run trops on first")?)
}

fn trops_dir() -> Result<TropsDir, Box<dyn Error>> {
    Ok(TropsDir::from_env(
        env::var_os("TROPS_DIR"),
        env::var_os("HOME"),
    )?)
}

/// One file that cannot be recorded does not stop the others.
fn run_add(files: &[PathBuf]) -> Result<(), Box<dyn Error>> {
    let (dir, session) = (trops_dir()?, required_session()?);
    let mut failed = 0;
    for file in files {
        let added = match add(&dir, &session, home().as_deref(), file) {
            Ok(added) => added,
            Err(error) => {
                eprintln!("trops: {error}");
                failed += 1;
                continue;
            }
        };
        let result = match (added.change, added.skipped) {
            (None, _) => "has not changed since it was last recorded.".to_owned(),
            (Some(Change::Deleted), _) => "was recorded as deleted.".to_owned(),
            (_, None) => "was recorded.".to_owned(),
            (_, Some(skipped)) => {
                format!("was recorded without its content, because it {skipped}.")
            }
        };
        println!("{} {result}", added.path.display());
    }
    match failed {
        0 => Ok(()),
        1 => Err("one file was not recorded".into()),
        _ => Err(format!("{failed} files were not recorded").into()),
    }
}

fn run_log(all: bool) -> Result<(), Box<dyn Error>> {
    let logs = history::logs(&trops_dir()?)?;
    let session = match current_session()? {
        Some(session) => session,
        None => {
            let started = logs.iter().map(|log| &log.records[0]);
            let last = started.max_by_key(|record| record.time);
            last.ok_or("nothing was recorded yet. Run trops on first")?
                .id
                .session
                .clone()
        }
    };
    let filter = Filter {
        session: Some(session),
        all,
    };
    let view = view::select(&logs, &filter);
    if view.rows.is_empty() {
        eprintln!("Nothing to show.");
    } else {
        let style = Style {
            width: terminal_size::terminal_size().map(|(width, _)| width.0.into()),
            zone: TimeZone::system(),
            now: session::now(),
            ids: all,
        };
        print(&table(&view.rows, &style))?;
    }
    match view.hidden {
        0 => {}
        1 => eprintln!("One small command is not shown. Use --all to see it."),
        hidden => eprintln!("{hidden} small commands are not shown. Use --all to see them."),
    }
    let unreadable: usize = logs.iter().map(|log| log.unreadable.len()).sum();
    if unreadable > 0 {
        eprintln!("trops: {unreadable} lines in the logs could not be read.");
    }
    Ok(())
}

/// Like `print!`, but it is fine if the reader stops early, such as `head`.
fn print(text: &str) -> std::io::Result<()> {
    match std::io::stdout().write_all(text.as_bytes()) {
        Err(error) if error.kind() != std::io::ErrorKind::BrokenPipe => Err(error),
        _ => Ok(()),
    }
}

fn run_setup(workspace: Option<Name>) -> Result<(), Box<dyn Error>> {
    let dir = trops_dir()?;
    let done = setup::setup(&dir, workspace)?;
    if done.is_new {
        println!("trops is set up.");
    } else {
        println!("trops was already set up.");
    }
    println!("  Directory: {}", dir.path().display());
    println!("  Records:   {}", done.root.folder());
    Ok(())
}
