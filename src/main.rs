// These stop trops if the reader has gone. Use `outln!`, `errln!` or `print`.
#![deny(clippy::print_stdout, clippy::print_stderr)]

use std::collections::{HashMap, HashSet};
use std::env;
use std::error::Error;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::OpenOptions;
use std::io::{self, IsTerminal, Read, Write};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{ArgGroup, Args, Parser, Subcommand};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use trops::add::add;
use trops::browse::{Browser, Left};
use trops::changes::{Changes, ChangesError, Key, answer_look, rules_for_one, rules_of};
use trops::config::{Config, TropsDir};
use trops::deletion::{self, Chosen, DeletionError, Plan};
use trops::file_list::LeftOut;
use trops::files::{Found, full_path, look};
use trops::git::Repo;
use trops::history::Log;
use trops::hook::{self, Antigravity, AntigravityNotice, ClaudeCode, Work};
use trops::mask::mask;
use trops::no_content::{self, NoContent};
use trops::other_host;
use trops::passed_on::{self, InvalidPassedOn};
use trops::permission::Unsent;
use trops::plugin::Plugin;
use trops::record::{
    self, Actor, Change, Details, Output, Record, RecordId, Session, SessionId, Skipped, Target,
};
use trops::recorded_files::{self, RecordedFiles};
use trops::removed::{self, Item, Removed, place_of};
use trops::requests;
use trops::root::{Name, Root};
use trops::running;
use trops::session::SessionError;
use trops::several::Targets;
use trops::shell::Shell;
use trops::show::{self, ShowError, Versions};
use trops::sync::Answer;
use trops::table::{Style, lines_to_choose, table};
use trops::tags::{self, Changed, Edit, TagName};
use trops::unread::State;
use trops::untagged;
use trops::versions::{self, Diffs, History, Part};
use trops::view::{self, By, Filter, Row};
use trops::when::When;
use trops::{
    capture, changes, check, command_line, connected, diff, export, file_list, history, hooked,
    output, session, session_log, setup, shell, ssh_config, sync, terminal, tmux,
};

/// Like `println!`, but it is fine if the reader stops early, such as `head`. The
/// command goes on, so that its work is complete.
macro_rules! outln {
    ($($text:tt)*) => { print_line("stdout", io::stdout(), format_args!($($text)*)) };
}

/// Like `eprintln!`, in the same way as `outln!`.
macro_rules! errln {
    ($($text:tt)*) => { print_line("stderr", io::stderr(), format_args!($($text)*)) };
}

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
    ///
    /// With `SendEnv LC_TROPS` in your ~/.ssh/config, a login with SSH from this
    /// shell also turns trops on there, with the same tags.
    On {
        /// Use the records of this workspace
        workspace: Option<Name>,
        /// Who works in this session
        #[arg(long, default_value = "human")]
        by: By,
        /// The name of the AI tool, with --by ai
        #[arg(long, value_name = "NAME", required_if_eq("by", "ai"), value_parser = tool_name)]
        tool: Option<String>,
        /// The ID that the AI tool itself uses. The same ID leads to the same
        /// session again
        #[arg(long, value_name = "ID", requires = "tool")]
        tool_session: Option<String>,
        /// Only start a session and print its ID, for hooks and for the shell
        /// setup
        #[arg(long)]
        print_session: bool,
        /// Used by the shell setup: also print the tags, and the file that they
        /// are in from now on, or `-` if SSH is not set up to pass them on
        #[arg(long, hide = true, requires = "print_session")]
        for_shell: bool,
        /// Used by the shell setup: take the tags from LC_TROPS
        #[arg(long, hide = true, requires = "for_shell", conflicts_with_all = ["workspace", "tool"])]
        after_ssh: bool,
    },
    /// Stop recording in this shell (alias: offtrops)
    Off,
    /// Show the recorded work as a table
    ///
    /// If tags are set, shows the newest work with them from all sessions.
    /// Otherwise shows the session of this shell, or the one that started last
    /// if trops is not on. With --tag, --host, --by, --since or --until, looks at
    /// all sessions. Small commands such as ls are left out.
    Log(LogOptions),
    /// Show one record in detail, or what is in a version of a file
    ///
    /// A record is shown with the changes in its files. For a file, only its
    /// content is printed, as it was recorded.
    #[command(
        override_usage = "trops show [OPTIONS] <RECORD>\n       trops show [--host <NAME>] <FILE> [VERSION]"
    )]
    Show {
        /// The ID of a record as shown by trops log, or a file. In the session of
        /// this shell, or in the one that started last, the number is enough. For
        /// a file with such a name, write ./12
        #[arg(value_name = "RECORD or FILE")]
        what: OsString,
        /// A version of the file, as shown by trops log <FILE>. Without it, the
        /// one that was recorded last
        #[arg(value_name = "VERSION", conflicts_with_all = ["output", "json"])]
        version: Option<String>,
        /// The version of a file that this host has recorded and shared. A
        /// record of another host needs only its ID
        #[arg(long, value_name = "NAME", conflicts_with_all = ["output", "json"])]
        host: Option<Name>,
        /// Also show the output that was kept with trops capture
        #[arg(long)]
        output: bool,
        /// Print one JSON object on each line
        #[arg(long)]
        json: bool,
    },
    /// List the files that were recorded in this workspace
    ///
    /// These are the files that changed while trops was on, from all sessions.
    /// trops does not watch them, so later changes from outside are not counted.
    /// For those below the directory that you are in: trops files .
    /// To find the files that changed since then: trops files --check
    ///
    /// Deleted files, those whose content is not recorded because of their
    /// directory, such as /tmp, and those that are not recorded any more are
    /// left out. To see them too: trops files --all
    Files {
        /// Only this file, or the files below this directory, such as . or /etc
        path: Option<PathBuf>,
        /// Only changes with this tag
        #[arg(long)]
        tag: Option<TagName>,
        /// Only changes of this session
        #[arg(long, value_name = "ID")]
        session: Option<SessionId>,
        /// Only changes by people, or only those by AI tools
        #[arg(long)]
        by: Option<By>,
        /// Only changes since then, such as 2h, 3d, 10:00 or 2026-12-24
        #[arg(long, value_name = "TIME")]
        since: Option<When>,
        /// Those that this host has recorded and shared, from all of its
        /// workspaces
        #[arg(long, value_name = "NAME")]
        host: Option<Name>,
        /// Compare the files with their last recorded versions, and list only
        /// those that are different
        ///
        /// Nothing is recorded. The other options choose the files. The exit
        /// code is 0 if nothing is different, 1 if something is, and 2 after an
        /// error, also if a file cannot be read.
        #[arg(long, conflicts_with = "host")]
        check: bool,
        /// Show the files that are left out too
        #[arg(short, long, conflicts_with = "check")]
        all: bool,
        /// Print one JSON object on each line
        #[arg(long)]
        json: bool,
    },
    /// Show what the last change did to a file, or compare its versions
    ///
    /// Compares the file as it is now with the version before the last recorded
    /// change, or with the one that you choose.
    Diff {
        file: PathBuf,
        /// A version, as shown by trops log <FILE>
        #[arg(value_name = "VERSION")]
        from: Option<String>,
        /// Compare with this version, and not with the file as it is now
        #[arg(value_name = "OTHER VERSION")]
        to: Option<String>,
        /// Compare the version that this host recorded last with the file as it
        /// is here now
        #[arg(long, value_name = "NAME", conflicts_with = "from")]
        host: Option<Name>,
    },
    /// Run a command as usual, and keep its output
    ///
    /// The output is masked and limited in size before it is stored. Use
    /// trops show <record> --output to see it.
    #[command(override_usage = "trops capture -- <COMMAND>...\n       trops capture --last")]
    Capture {
        #[arg(
            value_name = "COMMAND",
            required_unless_present = "last",
            conflicts_with = "last",
            trailing_var_arg = true,
            allow_hyphen_values = true
        )]
        command: Vec<OsString>,
        /// Keep the output of the last command instead. Needs tmux
        #[arg(long)]
        last: bool,
    },
    /// Show whether trops is recording, and where to
    Status {
        /// Used by the shell setup: this shell is recording
        #[arg(long, hide = true)]
        on: bool,
    },
    /// Tag the work from now on
    ///
    /// Without a tag, shows the tags that are set. New tags replace the ones
    /// that were set before. To keep those, use --add.
    #[command(group(ArgGroup::new("change").args(["tags", "add", "remove", "clear"]).multiple(true)))]
    Tag {
        /// For example an issue or task ID, such as 'app#12'
        #[arg(value_name = "TAG", conflicts_with_all = ["add", "remove", "clear"])]
        tags: Vec<TagName>,
        /// Add this tag, and keep the others. Can be given several times
        #[arg(long, value_name = "TAG", conflicts_with = "clear")]
        add: Vec<TagName>,
        /// Remove this tag, and keep the others. Can be given several times
        #[arg(long, value_name = "TAG", conflicts_with = "clear")]
        remove: Vec<TagName>,
        /// Remove all tags
        #[arg(long)]
        clear: bool,
        /// Change the tags of an earlier record or session instead
        ///
        /// Can be given several times, and takes a range of records in quotes,
        /// such as 'k7m2q9x4-[3-8]'. If one part is wrong, nothing is changed.
        #[arg(long, requires = "change")]
        id: Vec<Targets>,
    },
    /// Add a note to this session
    Note {
        /// In quotes, if it has spaces
        text: String,
        /// Who writes it, if it is not the one who works in this session
        #[arg(long)]
        by: Option<By>,
    },
    /// Record files now
    ///
    /// Use this for files that changed without being named on a command line,
    /// for example by a script. Run it without sudo, which hides the session of
    /// your shell from trops. After trops remove, files are recorded again from
    /// then on, and so is a directory.
    Add {
        #[arg(value_name = "FILE", required = true)]
        files: Vec<PathBuf>,
    },
    /// Delete single records, or those of files, and stop recording these files
    ///
    /// This is for what was recorded by mistake. It shows what it would delete,
    /// and asks before it does.
    ///
    /// With the ID of a record, it deletes a command with its kept output, an
    /// output, a note, or the words of a request. The records of files that the
    /// command changed stay.
    ///
    /// With a file, it deletes the records and the recorded content of this file.
    /// The file itself stays, and is not recorded any more. For a directory, it
    /// does the same for everything below it, and files that are created there
    /// later are not recorded either. The commands stay, also if they contain the
    /// name of such a file. To record a file or a directory again, use trops add.
    ///
    /// What was already sent to a shared repository stays in its Git history.
    Remove {
        /// Records such as k7m2q9x4-12, or files and directories
        ///
        /// Files do not have to exist any more. Write ./k7m2q9x4-12 for a file
        /// with a name like an ID.
        #[arg(value_name = "ID|PATH", required = true)]
        what: Vec<PathBuf>,
        /// Only stop recording these files. The earlier records stay
        #[arg(long, conflicts_with = "dry_run")]
        keep_records: bool,
        /// Only show what would be deleted
        #[arg(long)]
        dry_run: bool,
        /// Do not ask
        #[arg(long)]
        yes: bool,
    },
    /// Record changes in some directories without the content
    ///
    /// For example for source code, which is in a repository of its own. The
    /// log then says which file changed and when, but trops keeps no copy. The
    /// directories for temporary files, such as /tmp, are on this list from the
    /// start. Take one off to record the content there too.
    NoContent {
        #[command(subcommand)]
        action: NoContentAction,
    },
    /// Set up this host
    ///
    /// Creates the trops directory. It is $TROPS_DIR, or a directory with the
    /// name of this host in ~/.local/share/trops. It is safe to run this again.
    Setup {
        /// Keep these records apart from the others of this host
        #[arg(long, value_name = "NAME")]
        workspace: Option<Name>,
        /// Share the records with other hosts through this Git repository
        #[arg(long, value_name = "URL")]
        remote: Option<String>,
        /// Use this branch of the shared repository instead of main
        ///
        /// All hosts that share their records use the same one. If this host
        /// used another branch before, all of its records are sent to the new
        /// one. The old branch stays as it is.
        #[arg(long, value_name = "NAME", allow_hyphen_values = true)]
        branch: Option<String>,
        /// Allow to send the records to the shared repository without a question
        ///
        /// Without this, the first trops sync shows what it would send, and
        /// asks. This prints the same list.
        #[arg(long)]
        yes: bool,
        /// Exchange records by themselves, or only when you run trops sync
        ///
        /// A new setup is automatic. With manual, you can look at new records
        /// before they are sent: trops log --unsent. Alone, this changes nothing
        /// else. The setting is in config.toml.
        #[arg(long, value_name = "HOW")]
        sync: Option<SyncMode>,
    },
    /// Exchange records with the other hosts
    ///
    /// Needs a shared repository: trops setup --remote <url>. Before anything is
    /// sent to a repository and branch for the first time, this shows what it
    /// is, and asks.
    Sync {
        /// Allow to send for the first time without a question
        ///
        /// What is sent is still printed. After a change of the repository or
        /// the branch, trops asks again.
        #[arg(long)]
        yes: bool,
        /// Show what would be sent, but send nothing
        ///
        /// The records of the other hosts are still fetched.
        #[arg(long, conflicts_with = "yes")]
        dry_run: bool,
        /// Used by trops itself
        #[arg(long, hide = true, conflicts_with_all = ["yes", "dry_run"])]
        background: bool,
        /// Used by trops itself
        #[arg(long, hide = true, conflicts_with_all = ["background", "yes", "dry_run"])]
        later: bool,
    },
    /// Print the shell setup
    ///
    /// For zsh, add this line to ~/.zshrc: eval "$(trops shell-init zsh)".
    /// For bash, add this line to ~/.bashrc: eval "$(trops shell-init bash)".
    ShellInit { shell: Shell },
    /// Record a command that has already run, for hooks of AI tools
    ///
    /// Records in the session of $TROPS_SESSION. If that is the session of a
    /// person, or if --tool-session is given, the AI gets a session of its own.
    #[command(name = "record-command")]
    Record {
        #[command(flatten)]
        who: Who,
        /// Call this before the command runs, to find the files that it changes
        #[arg(long, conflicts_with_all = ["exit", "ms"])]
        before: bool,
        /// The exit code of the command
        #[arg(
            long,
            value_name = "CODE",
            allow_negative_numbers = true,
            required_unless_present = "before"
        )]
        exit: Option<i32>,
        /// How long it ran, in milliseconds
        #[arg(long)]
        ms: Option<u64>,
        /// Where it ran, if not in the current directory
        #[arg(long, value_name = "DIRECTORY")]
        cwd: Option<PathBuf>,
        /// The command line, in quotes. Without it, it is read from the input,
        /// where other users of this host cannot see it
        #[arg(value_name = "COMMAND", allow_hyphen_values = true)]
        command: Option<String>,
    },
    /// Record a file that is edited without a command, for hooks of AI tools and
    /// editors
    ///
    /// Call it with --before just before the edit, and without it afterwards.
    RecordFile {
        #[command(flatten)]
        who: Who,
        /// Call this before the edit
        #[arg(long)]
        before: bool,
        file: PathBuf,
    },
    /// Used by the ready-made hooks: read what the AI tool reports
    #[command(hide = true)]
    Hook { tool: HookTool },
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
        /// When the command ended, in microseconds since 1970. Shells from
        /// before an update leave it out
        #[arg(long)]
        ended: Option<u64>,
    },
    /// Used by the shell setup: keep the files that the command line from the
    /// input names, as they are before it runs
    #[command(hide = true)]
    BeforeShell {
        #[arg(long)]
        session: SessionId,
        #[arg(long)]
        cwd: PathBuf,
        /// The process of the shell. Shells from before an update leave it out
        #[arg(long)]
        shell: Option<i32>,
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

#[derive(Clone, Copy, clap::ValueEnum)]
enum HookTool {
    ClaudeCode,
    Antigravity,
}

#[derive(Args)]
struct Who {
    /// Who did it. By default, the one who works in the session
    #[arg(long)]
    by: Option<By>,
    /// The name of the AI tool
    #[arg(long, value_name = "NAME", required_if_eq("by", "ai"), value_parser = tool_name)]
    tool: Option<String>,
    /// The ID that the AI tool itself uses for its session
    #[arg(long, value_name = "ID", requires = "tool")]
    tool_session: Option<String>,
}

#[derive(Args, Clone)]
struct LogOptions {
    /// Show the history of this file instead, from all sessions of the
    /// workspace. Compare its versions with trops diff
    #[arg(conflicts_with_all = ["unread", "markdown"])]
    file: Option<PathBuf>,
    /// Show what each change of the file was
    #[arg(long, requires = "file")]
    diff: bool,
    /// Choose a row on the whole screen, and see its details as trops show does
    ///
    /// With a file, the details have only the difference of this file.
    ///
    /// Up and down, or k and j, choose a row, and Enter opens it. / searches,
    /// and q goes back or ends.
    #[arg(short, long, conflicts_with_all = ["diff", "markdown", "json"])]
    interactive: bool,
    /// Only work with this tag
    #[arg(long)]
    tag: Option<TagName>,
    /// Only this session
    #[arg(long, value_name = "ID")]
    session: Option<SessionId>,
    /// Only the session of this shell, also when it has a tag
    #[arg(long, conflicts_with_all = ["session", "unread"])]
    this_session: bool,
    /// All work that is connected to this session: over logins with SSH, on any
    /// host, and that of AI tools that were started there
    ///
    /// This is the default in a session without a tag. It starts from the
    /// session of this shell, or from --session.
    #[arg(long, conflicts_with_all = ["file", "unread"])]
    ssh: bool,
    /// Only work on this host. With a file, its history there
    #[arg(long, value_name = "NAME")]
    host: Option<Name>,
    /// Only the work of people, or only that of AI tools
    #[arg(long)]
    by: Option<By>,
    /// Only work since then, such as 2h, 3d, 10:00 or 2026-12-24
    #[arg(long, value_name = "TIME")]
    since: Option<When>,
    /// Only work before then, in the same forms. A day alone is meant with all
    /// of its work
    #[arg(long, value_name = "TIME")]
    until: Option<When>,
    /// Only the newest rows
    #[arg(long, value_name = "NUMBER")]
    limit: Option<NonZeroUsize>,
    /// The work of all sessions, of people and AI tools, on all hosts that
    /// share their records, with small commands
    ///
    /// Shows the newest 50 rows, unless --limit is given. Together with an
    /// option that chooses the work, such as --session, --tag, --by or --since,
    /// it shows all of that work, with small commands.
    #[arg(short, long)]
    all: bool,
    /// Show small commands too, such as ls, of the same work
    #[arg(long)]
    small: bool,
    /// Only what this session has not read yet, the oldest first
    ///
    /// Looks at the tags of this session, or at --tag, and leaves out the own
    /// work of this session. What is shown counts as read.
    #[arg(long, conflicts_with_all = ["session", "host", "by", "since", "until"])]
    unread: bool,
    /// Only records of this host that were not sent to the shared repository yet
    ///
    /// This is what the next trops sync sends, with small commands. It does not
    /// start a sync. Options such as --tag or --since show only a part of it.
    #[arg(long, conflicts_with_all = ["file", "ssh", "host", "unread", "requests"])]
    unsent: bool,
    /// The requests to AI tools instead, and how much was done for each
    ///
    /// The first line of a request is only shown if it was kept. This is a
    /// setting in config.toml.
    #[arg(long, conflicts_with_all = ["file", "interactive", "by", "small", "unread", "markdown"])]
    requests: bool,
    /// Print a table for an issue or a document
    #[arg(long, conflicts_with = "json")]
    markdown: bool,
    /// Print one JSON object on each line
    #[arg(long)]
    json: bool,
}

impl Command {
    /// Whether this may add records, which the other hosts should get.
    fn is_recording(&self) -> bool {
        match self {
            Self::Record { before, .. } | Self::RecordFile { before, .. } => !before,
            Self::RecordShell { .. }
            | Self::Hook { .. }
            | Self::Note { .. }
            | Self::Add { .. }
            | Self::Tag { .. } => true,
            _ => false,
        }
    }
}

/// When records are exchanged with the other hosts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum SyncMode {
    Automatic,
    Manual,
}

#[derive(Subcommand)]
enum NoContentAction {
    /// Record changes below these directories without the content
    Add {
        #[arg(value_name = "DIRECTORY", required = true)]
        directories: Vec<PathBuf>,
    },
    /// Record changes below these directories with the content again
    Remove {
        #[arg(value_name = "DIRECTORY", required = true)]
        directories: Vec<PathBuf>,
    },
    /// Show the directories
    List,
}

fn main() -> ExitCode {
    let command = Cli::parse().command;
    let is_recording = command.is_recording();
    // There, 1 says that something is different.
    let failure = match &command {
        Command::Files { check: true, .. } => ExitCode::from(2),
        _ => ExitCode::FAILURE,
    };
    let result = run(command);
    if is_recording && let Ok(dir) = trops_dir() {
        // Without a message, because it would come back after every command.
        // `trops status` shows how many records wait to be sent.
        let _ = sync::start_sending(&dir);
    }
    match result {
        Ok(code) => code,
        Err(error) => {
            errln!("trops: {error}");
            failure
        }
    }
}

fn run(command: Command) -> Result<ExitCode, Box<dyn Error>> {
    match command {
        Command::On {
            workspace,
            by,
            tool,
            tool_session,
            print_session: true,
            for_shell,
            after_ssh,
        } => {
            let (dir, parent) = (trops_dir()?, shell_session()?);
            let id = match (by, tool, tool_session) {
                (By::Human, None, _) if after_ssh => start_after_ssh(&dir)
                    .map_err(|error| format!("not turned on after this login with SSH: {error}"))?,
                (By::Ai, Some(tool), Some(id)) => {
                    session::of_tool(&dir, workspace, &tool, &id, parent.as_ref())?
                }
                (By::Ai, Some(tool), None) => {
                    session::start(&dir, workspace, Actor::Ai { tool }, parent.as_ref())?
                }
                (By::Human, None, _) => {
                    let id = session::start(&dir, workspace, Actor::Human, None)?;
                    // A shell inside of a command of another one.
                    if let Some(parent) = &parent {
                        session::note_started_from(&dir, &id, parent);
                    }
                    id
                }
                _ => return Err("--tool is only for --by ai".into()),
            };
            outln!("{id}");
            if for_shell {
                if has_old_setup(true) {
                    errln!("trops: warning: {OLD_SETUP}");
                }
                outln!("{}", tags::current(&dir, &id)?.join(", "));
                match passes_on() {
                    true => outln!("{}", dir.tags(&id).display()),
                    false => outln!("-"),
                }
            }
        }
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
            mut add,
            remove,
            clear,
            id,
        } if !id.is_empty() => {
            // Earlier work keeps its tags also without the option.
            add.extend(tags);
            let edit = if clear {
                Edit::Clear
            } else {
                Edit::Change { add, remove }
            };
            let parts = id.into_iter().flat_map(|Targets(parts)| parts).collect();
            let done = tags::change(&trops_dir()?, current_session()?, parts, edit)?;
            outln!("{}", tags_changed(&done));
        }
        Command::Tag {
            tags,
            add,
            remove,
            clear,
            id: _,
        } => {
            let dir = trops_dir()?;
            let session = required_session()?;
            let is_adjusted = !add.is_empty() || !remove.is_empty();
            let is_change = is_adjusted || clear || !tags.is_empty();
            if is_adjusted {
                tags::adjust(&dir, &session, add, remove)?;
            } else if is_change {
                tags::set(&dir, &session, tags)?;
            }
            let tags = tags::current(&dir, &session)?;
            warn_of_lasting_tags(&dir, &session, &tags)?;
            // An AI is started from the shell of a person, so say which of the
            // two sessions it was. Earlier records do not get the tags.
            if is_change && let Actor::Ai { tool } = session::actor(&dir, &session)? {
                let tags = match tags.as_slice() {
                    [] => "no tags".to_owned(),
                    tags => tags.join(", "),
                };
                outln!("New records of session {session} ({tool}) get: {tags}");
                return Ok(ExitCode::SUCCESS);
            }
            match tags.as_slice() {
                [] => outln!("No tags are set."),
                tags => outln!("Tags: {}", tags.join(", ")),
            }
        }
        Command::Note { text, by } => {
            let (dir, session) = (trops_dir()?, required_session()?);
            let actor = match (by, session::actor(&dir, &session)?) {
                (Some(By::Human), _) => Actor::Human,
                (Some(By::Ai), Actor::Human) => {
                    return Err("this is the session of a person. An AI needs the one that its hooks use. In Claude Code, check that the plugin of trops is enabled. For another tool, set TROPS_SESSION to what this prints: trops on --by ai --tool <name> --tool-session <id> --print-session".into());
                }
                (_, actor) => actor,
            };
            let (id, masked) = session::note(&dir, session, actor, &text)?;
            match masked {
                0 => outln!("Noted in record {id}."),
                _ => outln!("Noted in record {id}. A secret in it was masked."),
            }
        }
        Command::Add { files } => run_add(&files)?,
        Command::Remove {
            what,
            keep_records,
            dry_run,
            yes,
        } => {
            let options = RemoveOptions {
                keep_records,
                dry_run,
                yes,
            };
            run_remove(&what, options)?;
        }
        Command::NoContent { action } => run_no_content(action)?,
        Command::Log(options) => run_log(options)?,
        Command::Show {
            what,
            version,
            host,
            output,
            json,
        } => match what.to_str().filter(|_| version.is_none()) {
            Some(record) if is_record(record) && host.is_some() => {
                return Err(format!(
                    "--host is only for a file. To see the record: trops show {record}. If it is a file: trops show ./{record}"
                )
                .into());
            }
            Some(record) if is_record(record) => run_show(record, output, json)?,
            _ if output || json => {
                return Err("--output and --json are only for a record, and not for a file".into());
            }
            _ => run_show_file(Path::new(&what), version.as_deref(), host.as_ref())?,
        },
        Command::Capture { last: true, .. } => run_capture_last()?,
        Command::Capture { command, .. } => return run_capture(&command),
        Command::Files {
            path,
            tag,
            session,
            by,
            since,
            host,
            check,
            all,
            json,
        } => {
            let dir = trops_dir()?;
            let logs = logs_with(&dir, host.as_ref())?;
            let roots = roots(&dir, &logs, host.as_ref())?;
            let (zone, now) = (TimeZone::system(), session::now());
            let since = since.map(|since| since.start(now, &zone));
            let filter = Filter {
                sessions: session.map(|session| HashSet::from([session])),
                tags: tag.map(String::from).into_iter().collect(),
                by,
                since: since.transpose()?,
                all: true,
                ..Filter::default()
            };
            let path = path.map(|path| path_on(&path, host.as_ref())).transpose()?;
            // The list of removed files is about this host.
            let removed = match host {
                Some(_) => Removed::default(),
                None => Removed::load(&dir)?,
            };
            let rows = view::select(&logs, &filter).rows;
            if check {
                return run_check(&dir, &logs, &rows, path.as_deref(), &removed, json);
            }
            let mut parts = Vec::new();
            let mut left_out = LeftOut::default();
            for root in &roots {
                let of_root = |row: &&Row| versions::is_session_of(row.session, root);
                let rows: Vec<Row> = rows.iter().filter(of_root).cloned().collect();
                let mut files = file_list::list(&rows, path.as_deref(), &removed);
                if !all {
                    left_out.take_from(&mut files, path.as_deref());
                }
                if files.is_empty() {
                    continue;
                }
                if json {
                    if host.is_some() {
                        for file in &mut files {
                            file.host = Some(root.host.to_string());
                            file.workspace = root.workspace.as_ref().map(ToString::to_string);
                        }
                    }
                    parts.push(file_list::json(&files)?);
                    continue;
                }
                let style = Style {
                    width: None,
                    zone: zone.clone(),
                    now,
                    near: None,
                };
                parts
                    .push(heading(host.as_ref(), &roots, root) + &file_list::table(&files, &style));
            }
            let left_out = left_out.message();
            if !parts.is_empty() {
                print(&parts.join(if json { "" } else { "\n" }))?;
            } else if left_out.is_none() {
                errln!("Nothing to show.");
            }
            if let Some(left_out) = left_out {
                errln!("{left_out}");
            }
            let is_shown = |log: &&Log| roots.iter().any(|root| versions::is_of(log, root));
            warn_of_unreadable(logs.iter().filter(is_shown));
        }
        Command::Diff {
            file,
            host: Some(host),
            ..
        } => {
            let dir = trops_dir()?;
            let logs = logs_with(&dir, Some(&host))?;
            let path = path_on(&file, Some(&host))?;
            let histories = histories_of_host(&dir, &logs, &host, &path)?;
            let (home, style) = (home(), show_style());
            let result =
                show::compare_with_host(&dir, &host, &histories, home.as_deref(), &path, &style)?;
            print(&result.text)?;
            for note in result.notes {
                errln!("{note}");
            }
        }
        Command::Diff {
            file,
            from,
            to,
            host: None,
        } => {
            let dir = trops_dir()?;
            let root = current_root(&dir)?;
            let logs = history::logs(&dir)?;
            let path = full_path(&file)?;
            // The last change is that of this root. A version can be one that
            // `trops log <file>` shows, so also from others on this host.
            let history = match from {
                Some(_) => History::with_others(&logs, &root, &path),
                None => History::new(&logs, &root, &path),
            };
            let versions = match (&from, &to) {
                (None, _) => Versions::LastChange,
                (Some(from), None) => Versions::Since(from),
                (Some(from), Some(to)) => Versions::Between(from, to),
            };
            let home = home();
            let style = show_style();
            let result = show::compare(&dir, &history, home.as_deref(), &path, versions, &style)?;
            print(&result.text)?;
            for note in result.notes {
                errln!("{note}");
            }
        }
        Command::Status { on } => run_status(on)?,
        Command::Setup {
            workspace,
            remote,
            branch,
            yes,
            sync,
        } => {
            let is_about_more = workspace.is_some() || remote.is_some() || branch.is_some() || yes;
            match sync {
                Some(mode) if !is_about_more && setup::is_set_up(&trops_dir()?)? => {
                    run_sync_mode(mode)?;
                }
                _ => run_setup(workspace, remote.as_deref(), branch.as_deref(), yes, sync)?,
            }
        }
        Command::Sync { later: true, .. } => sync::send_later(&trops_dir()?)?,
        Command::Sync {
            background: true, ..
        } => {
            // Finds out whether trops is set up.
            setup::host(&trops_dir()?)?;
            sync::sync(&trops_dir()?, true, Answer::None)?;
        }
        Command::Sync { yes, dry_run, .. } => run_sync(yes, dry_run)?,
        Command::RecordShell {
            session,
            cwd,
            exit,
            ms,
            ended,
        } => {
            let line = read_line()?;
            let command = record::Command {
                cwd: cwd.clone(),
                command: line.clone(),
                exit,
                ms: Some(ms),
            };
            let dir = trops_dir()?;
            // Without it, only `trops capture` could record something twice.
            let _ = hooked::mark_shell_once(&dir, &session);
            let actor = session::actor(&dir, &session)?;
            let id = session::record_command(&dir, session.clone(), actor.clone(), command)?;
            // One of them must not stop the other.
            let files = changes(&dir, &session);
            let files = files.after(&line, Path::new(&cwd), exit, &actor, &id);
            let ran_for = Duration::from_millis(ms);
            let started = ended.map(|ended| Duration::from_micros(ended).saturating_sub(ran_for));
            let started = output::start(ran_for, started);
            output::attach(&dir, &actor, &id, &line, Some(started))?;
            let told = files?;
            if let Some(message) = told.about_busy_files() {
                errln!("trops: {message}");
            }
            if let Some(reason) = told.root_cannot_run {
                // The shell shows it once.
                return Err(reason.into());
            }
        }
        Command::Record {
            who,
            before,
            exit,
            ms,
            cwd,
            command,
        } => {
            let dir = trops_dir()?;
            let session = session_of(&dir, &who)?;
            let line = match command {
                Some(command) => command,
                None => read_line()?,
            };
            if line.trim().is_empty() {
                return Err("the command is empty".into());
            }
            let cwd = match cwd {
                Some(cwd) => std::path::absolute(cwd)?,
                None => env::current_dir()?,
            };
            let (work, key) = (work(&dir, &session), Key::command(&line, &cwd));
            let Some(exit) = exit.filter(|_| !before) else {
                work.before_command(key.clone(), &line, &cwd)?;
                work.start_call(key, &cwd)?;
                return Ok(ExitCode::SUCCESS);
            };
            // Without a call before the command, `trops capture` could not
            // know about this hook.
            if !work.is_in_call(key.clone())? {
                let shell = shell_session()?.filter(|id| *id != session);
                let mut sessions = [Some(session.clone()), shell].into_iter().flatten();
                if sessions.any(|id| hooked::take_captured(&dir, &id, &line)) {
                    return Ok(ExitCode::SUCCESS);
                }
            }
            let command = record::Command {
                cwd: cwd.to_string_lossy().into_owned(),
                command: line.clone(),
                exit,
                ms,
            };
            let result = work.after_command(key.clone(), command);
            work.end_call(key)?;
            if let Some(message) = result? {
                errln!("trops: {message}");
            }
        }
        Command::RecordFile { who, before, file } => {
            let dir = trops_dir()?;
            let session = session_of(&dir, &who)?;
            let work = work(&dir, &session);
            // The hook of an AI tool reports edits that belong to no command.
            if who.tool.is_none() && work.is_left_to_the_shell(&file)? {
                return Ok(ExitCode::SUCCESS);
            }
            let cwd = env::current_dir().ok();
            if before {
                work.before_edit(&file, cwd.as_deref())?;
            } else {
                work.after_edit(&file, cwd.as_deref())?;
            }
        }
        Command::Hook {
            tool: HookTool::ClaudeCode,
        } => claude_code_hook(),
        Command::Hook {
            tool: HookTool::Antigravity,
        } => antigravity_hook(),
        Command::BeforeShell {
            session,
            cwd,
            shell,
        } => {
            let dir = trops_dir()?;
            hooked::mark_shell(&dir, &session, shell)?;
            output::forget(&dir, &session)?;
            changes(&dir, &session).before(&read_line()?, &cwd)?;
        }
        Command::Look { trops_dir, home } => {
            let dir = TropsDir::from_env(Some(trops_dir), None)?;
            answer_look(&dir, home.as_deref(), std::io::stdin(), std::io::stdout())?;
        }
        Command::ShellInit { shell } => print(&shell::init(shell, &env::current_exe()?))?,
    }
    Ok(ExitCode::SUCCESS)
}

fn start_after_ssh(dir: &TropsDir) -> Result<SessionId, Box<dyn Error>> {
    let value = env::var(passed_on::VARIABLE).map_err(|_| InvalidPassedOn)?;
    Ok(session::start_after_ssh(dir, value.parse()?)?)
}

/// The session for the work of an AI tool, or of whoever works in the current
/// session.
fn session_of(dir: &TropsDir, who: &Who) -> Result<SessionId, Box<dyn Error>> {
    let by = who.by;
    let current = shell_session()?;
    let Some(tool) = who.tool.as_deref() else {
        let session = required_session()?;
        let is_human = session::actor(dir, &session)? == Actor::Human;
        if by == Some(By::Human) && !is_human {
            return Err("this is the session of an AI, and not of a person".into());
        }
        return Ok(session);
    };
    if by == Some(By::Human) {
        return Err("--tool is only for --by ai".into());
    }
    if let Some(id) = &who.tool_session {
        return Ok(session::of_tool(dir, None, tool, id, current.as_ref())?);
    }
    let current =
        current.ok_or("the session is not known. Give --tool-session, or set TROPS_SESSION")?;
    match session::actor(dir, &current)? {
        Actor::Ai { tool: name } if name == tool => Ok(current),
        // Then there is one session for each tool below this one.
        _ => {
            let id = format!("below {current}");
            Ok(session::of_tool(dir, None, tool, &id, Some(&current))?)
        }
    }
}

fn tool_name(text: &str) -> Result<String, &'static str> {
    if text.trim().is_empty() || text.contains(char::is_control) {
        Err("give the tool a name of one line")
    } else {
        Ok(text.trim().to_owned())
    }
}

fn read_line() -> std::io::Result<String> {
    let mut line = Vec::new();
    std::io::stdin().read_to_end(&mut line)?;
    Ok(String::from_utf8_lossy(&line).into_owned())
}

fn work<'a>(dir: &'a TropsDir, session: &'a SessionId) -> Work<'a> {
    let home = home();
    Work { dir, session, home }
}

/// Never fails, because the tool could then stop what the AI is doing. The user
/// sees a message instead.
fn claude_code_hook() {
    let mut messages = Vec::new();
    let mut told = None;
    let mut run = || -> Result<(), (bool, Box<dyn Error>)> {
        let visible = |error: Box<dyn Error>| (true, error);
        let mut json = Vec::new();
        io::stdin()
            .read_to_end(&mut json)
            .map_err(|error| visible(error.into()))?;
        let call = ClaudeCode::read(&json).map_err(|error| visible(error.into()))?;
        let dir = trops_dir().map_err(visible)?;
        if call.is_start()
            && let Some(plugin) = Plugin::from_env()
        {
            if call.is_new_start() {
                messages.extend(plugin.problem().map(|problem| format!("trops: {problem}")));
            }
            // Without it, only `trops status` does not know the plugin.
            if dir.config().exists() {
                let _ = plugin.save(&dir);
            }
        }
        // It was said at the start. Saying it for each command would disturb.
        if !call.is_start() && !dir.config().exists() {
            return Ok(());
        }
        // Without a message: nothing may stand in the way of the request, and the
        // next command has the same problem and says so.
        if call.is_request() {
            if let Ok(parent) = enclosing_session(&dir, HookTool::ClaudeCode) {
                let _ = call.record_request(&dir, parent.as_ref());
            }
            return Ok(());
        }
        let mut result = || -> Result<(), Box<dyn Error>> {
            let parent = enclosing_session(&dir, HookTool::ClaudeCode)?;
            let session = call.session(&dir, parent.as_ref())?;
            if !call.is_start() {
                told = call.record(&work(&dir, &session))?;
                return Ok(());
            }
            // So that `trops note` and `trops log` in the commands of the AI
            // are about its own session.
            if let Some(path) = env::var_os("CLAUDE_ENV_FILE") {
                let mut file = OpenOptions::new().append(true).create(true).open(path)?;
                writeln!(file, "export TROPS_SESSION={session}")?;
                // It belongs to the person who started the AI. The next host
                // must not take the AI for that person.
                writeln!(file, "unset {}", passed_on::VARIABLE)?;
            }
            Ok(())
        };
        // The same problem comes again after the command.
        result().map_err(|error| (!call.is_before(), error))
    };
    if let Err((true, error)) = run() {
        messages.push(format!("trops could not record this: {error}"));
    }
    messages.extend(told.map(|message| format!("trops: {message}")));
    if !messages.is_empty() {
        let message = messages.join("\n");
        outln!("{}", serde_json::json!({ "systemMessage": message }));
    }
}

/// Never fails, because the tool could then stop what the AI is doing.
fn antigravity_hook() {
    let mut messages = Vec::new();
    let mut is_start = false;
    let mut is_request = false;
    let mut is_before = false;
    let mut told = None;
    let mut notice_dir: Option<TropsDir> = None;
    let mut run = || -> Result<(), (bool, Box<dyn Error>)> {
        let visible = |error: Box<dyn Error>| (true, error);
        let dir = trops_dir().map_err(visible)?;
        if dir.config().exists() {
            notice_dir = Some(dir.clone());
        }
        let mut json = Vec::new();
        io::stdin()
            .read_to_end(&mut json)
            .map_err(|error| visible(error.into()))?;
        let call = Antigravity::read(&json).map_err(|error| visible(error.into()))?;
        is_start = call.is_start();
        is_request = call.is_request();
        is_before = call.is_before();
        if is_start {
            // A fresh session clears a notice that was already shown, while an
            // unshown notice from earlier is still shown once below.
            if dir.config().exists() {
                AntigravityNotice::clear_if_shown(&dir);
                if let Some(pending) = AntigravityNotice::take_unshown(&dir) {
                    messages.push(format_antigravity_notice(&pending));
                }
            }
            if let Some(plugin) = Plugin::from_env_antigravity() {
                messages.extend(plugin.problem().map(|problem| format!("trops: {problem}")));
                if dir.config().exists() {
                    let _ = plugin.save(&dir);
                }
            }
        }
        // It was said at the start. Saying it for each command would disturb.
        if !is_start && !dir.config().exists() {
            return Ok(());
        }
        // `PreInvocation` is the next hook event after `PostToolUse` that can
        // show a message to the user without stopping or failing the turn.
        if is_request {
            if let Some(pending) = AntigravityNotice::take_unshown(&dir) {
                messages.push(format_antigravity_notice(&pending));
            }
            if let Ok(parent) = enclosing_session(&dir, HookTool::Antigravity) {
                let _ = call.record_request(&dir, parent.as_ref());
            }
            return Ok(());
        }
        let mut result = || -> Result<(), Box<dyn Error>> {
            let parent = enclosing_session(&dir, HookTool::Antigravity)?;
            let session = call.session(&dir, parent.as_ref())?;
            if !is_start {
                told = call.record(&work(&dir, &session))?;
            }
            Ok(())
        };
        // The same problem comes again after the command.
        result().map_err(|error| (!is_before, error))
    };
    let outcome = run();
    let can_show_now = is_start || is_request;
    let mut deferred = Vec::new();
    if let Err((true, error)) = outcome {
        let text = format!("trops could not record this: {error}");
        if can_show_now {
            messages.push(text);
        } else {
            deferred.push(text);
        }
    }
    if let Some(message) = told {
        if can_show_now {
            messages.push(format_antigravity_notice(&message));
        } else {
            deferred.push(message);
        }
    }
    if !deferred.is_empty()
        && let Some(dir) = &notice_dir
    {
        let _ = AntigravityNotice::save(dir, deferred.join("\n"));
    }
    if is_before {
        outln!("{}", serde_json::json!({ "decision": "allow" }));
    } else if can_show_now && !messages.is_empty() {
        let message = messages.join("\n");
        outln!(
            "{}",
            serde_json::json!({
                "injectSteps": [
                    {
                        "systemMessage": {
                            "systemMessage": message,
                            "metadata": {
                                "user_markdown": message
                            }
                        }
                    }
                ]
            })
        );
    } else {
        outln!("{{}}");
    }
}

fn format_antigravity_notice(message: &str) -> String {
    if message.starts_with("trops") {
        message.to_owned()
    } else {
        format!("trops: {message}")
    }
}

/// The enclosing session when a hook starts or updates an AI session, ignoring
/// the tool that is calling the hook itself so nested AI tools link to their
/// outer tool.
fn enclosing_session(
    dir: &TropsDir,
    current: HookTool,
) -> Result<Option<SessionId>, Box<dyn Error>> {
    let shell = shell_session()?;
    let other_ai = match current {
        HookTool::ClaudeCode => Antigravity::around_us(dir)?,
        HookTool::Antigravity => ClaudeCode::around_us(dir)?,
    };
    let mut ai_candidates = Vec::new();
    if let Some(id) = other_ai {
        ai_candidates.push(id);
    }
    if let Some(id) = &shell
        && let Ok(Actor::Ai { tool }) = session::actor(dir, id)
    {
        let own = match current {
            HookTool::ClaudeCode => ClaudeCode::TOOL,
            HookTool::Antigravity => Antigravity::TOOL,
        };
        if tool != own {
            ai_candidates.push(id.clone());
        }
    }
    if let Some(inner) = hook::innermost(dir, ai_candidates) {
        return Ok(Some(inner));
    }
    Ok(shell)
}

fn changes<'a>(dir: &'a TropsDir, session: &'a SessionId) -> Changes<'a> {
    Changes {
        dir,
        session,
        home: home(),
        key: Key::shell(),
    }
}

fn home() -> Option<PathBuf> {
    env::var_os("HOME").map(PathBuf::from)
}

/// The session that this program was called from.
fn current_session() -> Result<Option<SessionId>, Box<dyn Error>> {
    let shell = shell_session()?;
    let dir = trops_dir()?;
    let mut ai_candidates = Vec::new();
    if let Some(id) = ClaudeCode::around_us(&dir)? {
        ai_candidates.push(id);
    }
    if let Some(id) = Antigravity::around_us(&dir)? {
        ai_candidates.push(id);
    }
    if let Some(id) = &shell
        && let Ok(Actor::Ai { .. }) = session::actor(&dir, id)
    {
        ai_candidates.push(id.clone());
    }
    if let Some(inner) = hook::innermost(&dir, ai_candidates) {
        return Ok(Some(inner));
    }
    // An AI may only know the session of the person who started it.
    Ok(shell)
}

/// The session in the environment. For an AI that has none of its own yet, it is
/// the one of the person who started it.
fn shell_session() -> Result<Option<SessionId>, Box<dyn Error>> {
    match env::var("TROPS_SESSION") {
        Ok(id) if !id.is_empty() => Ok(Some(id.parse()?)),
        _ => Ok(None),
    }
}

fn required_session() -> Result<SessionId, Box<dyn Error>> {
    Ok(current_session()?.ok_or_else(|| {
        if is_started_by_sudo() {
            "sudo hides the session of your shell from trops. Run it again without sudo"
        } else {
            "not on in this shell. Run trops on first"
        }
    })?)
}

/// `false` in a shell that was started with `sudo`, because `trops on` works
/// there.
fn is_started_by_sudo() -> bool {
    env::var("SUDO_COMMAND").is_ok_and(|line| {
        let program = line.split(' ').next().unwrap_or_default();
        Path::new(program).file_name() == Some(OsStr::new("trops"))
    })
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
    // The file is still recorded if this directory is gone.
    let cwd = env::current_dir().ok();
    let mut failed = 0;
    for file in files {
        if file.is_dir()
            && let Some(path) = record_again(&dir, file)?
        {
            outln!(
                "Changes below {} are recorded again from now on.",
                path.display()
            );
            continue;
        }
        let added = match add(&dir, &session, home().as_deref(), cwd.as_deref(), file) {
            Ok(added) => added,
            Err(error) => {
                errln!("trops: {error}");
                failed += 1;
                continue;
            }
        };
        let is_content_kept = added.change.is_some() && added.skipped.is_none();
        let result = match (added.change, added.skipped) {
            (None, _) if added.looked_at_again => {
                "has not changed. trops looks at it around each command again.".to_owned()
            }
            (None, _) => "has not changed since it was last recorded.".to_owned(),
            (Some(Change::Deleted), _) => "was recorded as deleted.".to_owned(),
            (_, None) => "was recorded.".to_owned(),
            (_, Some(skipped)) => {
                format!("was recorded without its content, because it {skipped}.")
            }
        };
        outln!("{} {result}", added.path.display());
        if is_content_kept {
            let later = look(&added.path, &rules_of(&dir, home().as_deref())?);
            let why = match later {
                Ok(Found::File(file)) => match file.skipped {
                    Some(Skipped::NoContent) => Some("as for its directory"),
                    Some(Skipped::Binary) => Some("because it is binary"),
                    _ => None,
                },
                _ => None,
            };
            if let Some(why) = why {
                outln!("Its later changes are recorded without the content, {why}.");
            }
        }
        if removed::set(&dir, &[Item::File(added.path)], false)?.contains(&true) {
            outln!("From now on, its changes are recorded again.");
        }
    }
    match failed {
        0 => Ok(()),
        1 => Err("one file was not recorded".into()),
        _ => Err(format!("{failed} files were not recorded").into()),
    }
}

/// Takes a directory off the list of `trops remove`. Nothing if it was not on it.
fn record_again(dir: &TropsDir, directory: &Path) -> Result<Option<PathBuf>, Box<dyn Error>> {
    let path: PathBuf = full_path(directory)?.components().collect();
    let items = [Item::Directory(path.clone())];
    let was_removed = removed::set(dir, &items, false)?.contains(&true);
    Ok(was_removed.then_some(path))
}

fn run_no_content(action: NoContentAction) -> Result<(), Box<dyn Error>> {
    let dir = trops_dir()?;
    // Finds out whether trops is set up.
    setup::host(&dir)?;
    let mut failed = false;
    match action {
        NoContentAction::Add { directories } => {
            for directory in directories {
                match no_content::add(&dir, &directory) {
                    Ok((path, true)) => outln!(
                        "Changes below {} are recorded without the content from now on. Earlier records stay.",
                        path.display()
                    ),
                    Ok((path, false)) => outln!("{} was already on the list.", path.display()),
                    Err(error) => {
                        errln!("trops: {error}");
                        failed = true;
                    }
                }
            }
        }
        NoContentAction::Remove { directories } => {
            for directory in directories {
                let (path, was_there) = no_content::remove(&dir, &directory)?;
                let shown = path.display();
                let is_covered = NoContent::load(&dir)?.covers(&path)?;
                if !was_there && is_covered {
                    errln!(
                        "trops: {shown} is not on the list itself, but it is below a directory on it, so its content is still not recorded. To see the list: trops no-content list"
                    );
                    failed = true;
                } else if !was_there {
                    errln!("trops: {shown} is not on the list. To see it: trops no-content list");
                    failed = true;
                } else if is_covered {
                    outln!(
                        "{shown} was taken off the list, but it is still below another directory on it. To see it: trops no-content list"
                    );
                } else {
                    outln!(
                        "Changes below {shown} are recorded with the content again from now on."
                    );
                }
            }
        }
        NoContentAction::List => {
            let list = NoContent::load(&dir)?;
            for path in list.listed() {
                outln!("{path}");
            }
            for path in list.defaults() {
                outln!("{path} (by default)");
            }
            if list.listed().next().is_none() && list.defaults().next().is_none() {
                errln!(
                    "No directory is on the list, so all changes are recorded with the content."
                );
            }
        }
    }
    match failed {
        true => Err("the list was not changed for every directory".into()),
        false => Ok(()),
    }
}

/// What `trops remove` was asked to do.
struct RemoveOptions {
    keep_records: bool,
    dry_run: bool,
    yes: bool,
}

fn run_remove(what: &[PathBuf], options: RemoveOptions) -> Result<(), Box<dyn Error>> {
    let dir = trops_dir()?;
    // Finds out whether trops is set up.
    setup::host(&dir)?;
    let (mut ids, mut paths) = (Vec::new(), Vec::new());
    for what in what {
        // Only a whole ID. A number alone is too easy to mistake.
        match what.to_str().map(str::parse::<RecordId>) {
            Some(Ok(id)) => ids.push(id),
            _ => paths.push(what),
        }
    }
    if options.keep_records && !ids.is_empty() {
        return Err("--keep-records is only for files and directories".into());
    }
    let logs = history::logs(&dir)?;
    let recorded: HashSet<&Path> = logs
        .iter()
        .flat_map(|log| &log.records)
        .filter_map(|record| match &record.details {
            Details::File(file) => Some(Path::new(&file.path)),
            _ => None,
        })
        .collect();
    let mut failed = false;
    let mut items: Vec<Item> = Vec::new();
    for given in paths {
        let path = full_path(given).unwrap_or_else(|_| given.clone());
        // Without a `/` at the end.
        let path: PathBuf = path.components().collect();
        let is_below = |file: &&Path| **file != *path && file.starts_with(&path);
        let was_recorded = recorded.contains(&*path);
        // It may be gone, but it was a directory if there were files in it.
        let item = if path.is_dir() || (!path.exists() && recorded.iter().any(is_below)) {
            Item::Directory(path)
        } else if path.exists() || was_recorded || Removed::load(&dir)?.contains(&path) {
            Item::File(path)
        } else {
            errln!(
                "trops: {} does not exist, and was never recorded",
                path.display()
            );
            let is_number = |name: &str| name.parse::<u64>().is_ok();
            if given.to_str().is_some_and(is_number) {
                errln!("trops: to delete a record, give its whole ID, such as k7m2q9x4-12");
            }
            failed = true;
            continue;
        };
        // A directory can have several names, such as `/tmp` on macOS. Otherwise,
        // the records with another name would stay without a word.
        let others = recorded.iter().filter(|file| match &item {
            Item::File(path) if !options.keep_records => {
                **file != *path
                    && file.file_name() == path.file_name()
                    && place_of(file) == place_of(path)
            }
            _ => false,
        });
        let others: Vec<Item> = others.map(|file| Item::File(file.to_path_buf())).collect();
        for item in [item].into_iter().chain(others) {
            if !items.contains(&item) {
                items.push(item);
            }
        }
    }
    let result = || match failed {
        true => Err("not every file was removed".into()),
        false => Ok(()),
    };
    if items.is_empty() && ids.is_empty() {
        return result();
    }
    if options.keep_records {
        let is_new = removed::set(&dir, &items, true)?;
        print_removed(&items, &is_new, " Earlier records stay.");
        return result();
    }

    let plan = deletion::plan(&dir, &items, &ids).map_err(|error| refusal(error, &ids))?;
    let repo = Repo::new(dir.repo());
    if options.dry_run {
        print_gone(&plan);
        if plan.is_empty() {
            outln!("There are no records to delete.");
        } else {
            let repo = io::stdout().is_terminal().then_some(&repo);
            print(&deletion_list(&plan, &items, None, repo)?)?;
            outln!("Nothing was deleted.");
        }
        return result();
    }
    let is_terminal = std::io::stdin().is_terminal();
    if !plan.is_empty() && !options.yes {
        // Next to the question, wherever the output goes.
        let repo = io::stderr().is_terminal().then_some(&repo);
        print_to(io::stderr(), &deletion_list(&plan, &items, Some(10), repo)?)?;
        if !is_terminal {
            return Err("nothing was deleted, because there is no terminal to ask in. A person can run trops remove in a terminal, or allow it with --yes. To only stop recording files: --keep-records".into());
        }
        if !ask("Delete these records? They cannot be brought back.")? {
            outln!("Nothing was deleted, and nothing else has changed.");
            return Ok(());
        }
    }
    let done = deletion::delete(&dir, &items, &ids).map_err(|error| refusal(error, &ids))?;
    print_gone(&done.plan);
    if !done.plan.is_empty() {
        outln!("Deleted {}.", what_goes(&done.plan));
        if options.yes {
            print(&what_stays(&done.plan))?;
        }
    }
    print_removed(&items, &done.is_new, "");
    // The other hosts lose them with their next sync after this one.
    if done.plan.is_sent {
        let _ = sync::start_sending(&dir);
    }
    result()
}

fn print_removed(items: &[Item], is_new: &[bool], more: &str) {
    for (item, is_new) in items.iter().zip(is_new) {
        let path = item.path().display();
        match item {
            _ if !is_new => outln!("{path} was already removed."),
            Item::File(_) => {
                outln!("{path} is not recorded from now on.{more} To record it again: trops add")
            }
            Item::Directory(_) => outln!(
                "Files below {path} are not recorded from now on, and neither are new ones.{more} To record them again: trops add {path}"
            ),
        }
    }
}

fn print_gone(plan: &Plan) {
    for id in &plan.gone {
        outln!("Nothing is left of {id} that could be deleted.");
    }
}

/// The user may have meant a file with such a name.
fn refusal(error: DeletionError, ids: &[RecordId]) -> Box<dyn Error> {
    let DeletionError::Refused(_) = error else {
        return error.into();
    };
    let mut text = format!("{error}\ntrops: nothing was deleted");
    let is_file = |id: &&RecordId| Path::new(&id.to_string()).exists();
    if let Some(id) = ids.iter().find(is_file) {
        text += &format!(". If you mean the file with this name: trops remove ./{id}");
    }
    text.into()
}

/// Such as `2 commands, 1 output and 3 records of 1 file`.
fn what_goes(plan: &Plan) -> String {
    let count = |kind: fn(&Details) -> bool| {
        let chosen = plan.chosen.iter();
        chosen.filter(|chosen| kind(&chosen.record.details)).count()
    };
    let with_commands: usize = plan.chosen.iter().map(|chosen| chosen.outputs.len()).sum();
    let parts = [
        (count(|kind| matches!(kind, Details::Command(_))), "command"),
        (
            count(|kind| matches!(kind, Details::Output(_))) + with_commands,
            "output",
        ),
        (count(|kind| matches!(kind, Details::Note(_))), "note"),
    ];
    let mut parts: Vec<String> = parts
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, name)| counted(count, name))
        .collect();
    match count(|kind| matches!(kind, Details::Request(_))) {
        0 => {}
        requests => parts.push(format!("the words of {}", counted(requests, "request"))),
    }
    if plan.records > 0 {
        parts.push(format!(
            "{} of {}",
            records(plan.records),
            counted(plan.files.len(), "file")
        ));
    }
    joined(parts).unwrap_or_default()
}

fn counted(count: usize, name: &str) -> String {
    match count {
        1 => format!("1 {name}"),
        count => format!("{count} {name}s"),
    }
}

/// A record that is about to be deleted. Its text can have the secret in it, so
/// it is left out without a `repo`, which is the case if this does not go to a
/// terminal.
fn chosen_record(chosen: &Chosen, repo: Option<&Repo>) -> Result<String, Box<dyn Error>> {
    let time = |record: &Record| {
        let time = record.time.to_zoned_datetime(TimeZone::system());
        time.strftime("%Y-%m-%d %H:%M:%S").to_string()
    };
    let indented = |text: &str| -> String {
        let text = beginning_and_end(text);
        text.lines().map(|line| format!("    {line}\n")).collect()
    };
    let record = &chosen.record;
    let (kind, text) = match &record.details {
        Details::Command(command) => ("command", Some(command.command.as_str())),
        Details::Note(note) => ("note", Some(note.text.as_str())),
        Details::Request(request) => ("words of a request", request.text.as_deref()),
        _ => ("output", None),
    };
    let about = format!("  {} ({kind}, {})\n", record.id, time(record));
    let mut list = match &record.details {
        Details::Output(_) => String::new(),
        _ => about,
    };
    if let (Some(text), Some(_)) = (text, repo) {
        list += &indented(text);
    }
    let own = match &record.details {
        Details::Output(output) => Some((&record.id, output)),
        _ => None,
    };
    let with_command = chosen.outputs.iter().map(|(id, output)| (id, output));
    for (id, output) in own.into_iter().chain(with_command) {
        list += &format!("  {id} (output of {}, {} bytes)\n", output.of, output.bytes);
        if let Some(repo) = repo {
            list += &indented(&show::output_text(output, repo)?);
        }
    }
    Ok(list)
}

/// What is about to be deleted, with some of the records and the names of some
/// files, or all of them.
fn deletion_list(
    plan: &Plan,
    items: &[Item],
    limit: Option<usize>,
    repo: Option<&Repo>,
) -> Result<String, Box<dyn Error>> {
    let content = match plan.records {
        0 => "",
        _ => ", with the recorded content",
    };
    let mut text = format!("To delete: {}{content}\n", what_goes(plan));
    let limit = limit.unwrap_or(usize::MAX);
    for chosen in plan.chosen.iter().take(limit) {
        text += &chosen_record(chosen, repo)?;
    }
    if let Some(more @ 1..) = plan.chosen.len().checked_sub(limit) {
        text += &format!("  and {more} more. To see all of them: --dry-run\n");
    }
    if !plan.chosen.is_empty() && repo.is_none() {
        text += "What is in these records is only shown in a terminal.\n";
    }
    for (path, count) in plan.files.iter().take(limit) {
        text += &format!("  {} ({})\n", diff::visible(path), records(*count));
    }
    if let Some(more @ 1..) = plan.files.len().checked_sub(limit) {
        text += &format!("  and {more} more. To see all of them: --dry-run\n");
    }
    let is_directory = |item: &Item| matches!(item, Item::Directory(_));
    if plan.is_everything && items.iter().any(is_directory) {
        text += "These are all files that were recorded here.\n";
    }
    if plan.records > 0 {
        text += "The files themselves are not touched.\n";
    }
    Ok(text + &what_stays(plan))
}

/// Enough of these names to find what is meant.
fn some_of(names: Vec<String>) -> String {
    const SHOWN: usize = 10;
    let more = names.len().saturating_sub(SHOWN);
    let shown = names[..names.len() - more].join(", ");
    match more {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

/// What a person may not expect after a deletion.
fn what_stays(plan: &Plan) -> String {
    let mut text = match plan.commands {
        0 => String::new(),
        1 => "1 command that contains the name of a deleted file stays.\n".to_owned(),
        count => format!("{count} commands that contain the name of a deleted file stay.\n"),
    };
    if !plan.changed.is_empty() {
        let files = counted(plan.changed.len(), "file");
        let names = plan.changed.iter().map(|path| diff::visible(path));
        text += &format!(
            "The records of {files} that the command changed stay, with the content: {}. To delete them too: trops remove <file>\n",
            some_of(names.collect())
        );
    }
    if !plan.same.is_empty() {
        let names = plan.same.iter().map(ToString::to_string);
        let (others, stay) = match plan.same.len() {
            1 => ("1 other record has".to_owned(), "stays"),
            count => (format!("{count} other records have"), "stay"),
        };
        text += &format!(
            "{others} the same text, and {stay}: {}\n",
            some_of(names.collect())
        );
    }
    if plan.is_sent {
        text += "Some of this was already sent. After the next sync, no host shows it any more, but it stays in the Git history of the shared repository and in the copies of other hosts. If there was a password or a key in it, change the password or the key.\n";
    }
    text
}

/// How many rows `trops log` shows if nothing says which work to show. Nobody
/// asked for that work by name, and it can go back for weeks.
const ROWS_BY_DEFAULT: usize = 50;

fn run_log(mut options: LogOptions) -> Result<(), Box<dyn Error>> {
    if options.interactive
        && let Some(problem) = terminal::problem()
    {
        return Err(format!("the log cannot be opened with -i, because {problem}").into());
    }
    // The log on this host can be shown in any case. `trops status` says why
    // a sync did not work.
    // Whoever looks at what was not sent yet may want to delete some of it.
    if !options.unsent
        && let Err(error) = sync::start(&trops_dir()?)
    {
        errln!("trops: cannot sync: {error}");
    }
    if options.this_session {
        options.session = Some(required_session()?);
    }
    let mut browser = Browser::new(options.unread);
    // Without trops on, the list is that of the newest session. It stays that one
    // when another one starts in the meantime.
    let mut newest = None;
    while show_log(options.clone(), &mut browser, &mut newest)? == Left::Reload {}
    Ok(())
}

/// What `trops tag --id` did.
fn tags_changed(done: &tags::Done) -> String {
    let mut lines = Vec::new();
    if let Some((tags, of)) = changed_together(&done.changed, |changed| &changed.removed) {
        lines.push(format!("Removed {tags} from {of}."));
    }
    if let Some((tags, of)) = changed_together(&done.changed, |changed| &changed.added) {
        lines.push(format!("Tagged {of} with {tags}."));
    }
    let it = match done.wanted.len() {
        1 => "it",
        _ => "them",
    };
    match (done.unchanged, lines.last_mut()) {
        (0, _) => {}
        (1, Some(line)) => *line += &format!(" 1 other had {it} already."),
        (number, Some(line)) => *line += &format!(" {number} others had {it} already."),
        (1, None) => lines.push(format!(
            "The record has {} already.",
            done.wanted.join(", ")
        )),
        (number, None) => lines.push(format!(
            "All {number} records have {} already.",
            done.wanted.join(", ")
        )),
    }
    lines.join("\n")
}

/// The tags that were added or removed, and what they belong to.
fn changed_together(
    all: &[Changed],
    tags_of: fn(&Changed) -> &Vec<String>,
) -> Option<(String, String)> {
    let mut tags: Vec<&str> = Vec::new();
    let mut records = Vec::new();
    let mut of = Vec::new();
    for changed in all.iter().filter(|changed| !tags_of(changed).is_empty()) {
        for tag in tags_of(changed) {
            if !tags.contains(&tag.as_str()) {
                tags.push(tag);
            }
        }
        match &changed.target {
            Target::Record(id) => records.push(id),
            Target::Session(id) => {
                let who = match &changed.actor {
                    Actor::Human => "human",
                    Actor::Ai { tool } => tool,
                };
                let records = match changed.records {
                    1 => "1 record".to_owned(),
                    number => format!("{number} records"),
                };
                of.push(format!("session {id} ({who}, {records})"));
            }
        }
    }
    match records.as_slice() {
        [] => {}
        [id] => of.insert(0, format!("record {id}")),
        records => of.insert(0, format!("{} records", records.len())),
    }
    let last = of.pop()?;
    let of = match of.is_empty() {
        true => last,
        false => format!("{} and {last}", of.join(", ")),
    };
    Some((tags.join(", "), of))
}

/// The time of --since and --until.
fn period(
    since: Option<When>,
    until: Option<When>,
    now: Timestamp,
    zone: &TimeZone,
) -> Result<(Option<Timestamp>, Option<Timestamp>), Box<dyn Error>> {
    let since = since.map(|since| since.start(now, zone));
    let until = until.map(|until| until.end(now, zone));
    let (since, until) = (since.transpose()?, until.transpose()?);
    match (since, until) {
        (Some(since), Some(until)) if until < since => {
            Err("the time of --until is before the one of --since".into())
        }
        _ => Ok((since, until)),
    }
}

/// Reads the records and shows them once. With `-i`, the user can ask for them
/// again, and then nothing is written below the list yet.
fn show_log(
    mut options: LogOptions,
    browser: &mut Browser,
    newest: &mut Option<SessionId>,
) -> Result<Left, Box<dyn Error>> {
    let form = Form::of(&options);
    if let Some(file) = &options.file {
        return run_file_log(file, &options, browser);
    }
    if options.unread {
        run_unread(options, browser)?;
        return Ok(Left::Quit);
    }
    if options.unsent {
        return run_unsent(options, form, browser);
    }
    let logs = history::logs(&trops_dir()?)?;
    if newest.is_none() {
        *newest = history::newest(&logs);
    }
    let is_chosen = options.tag.is_some()
        || options.host.is_some()
        || options.by.is_some()
        || options.since.is_some()
        || options.until.is_some();
    // Without a choice, the list can get very long.
    let has_usual_limit = options.session.is_none() && !options.ssh && !is_chosen;
    let is_everywhere = is_chosen || options.all;
    let current = current_session()?;
    if options.ssh && options.session.is_none() {
        let session = current.clone().or_else(|| newest.clone());
        options.session = Some(session.ok_or("nothing was recorded yet. Run trops on first")?);
    }
    // Whoever has set a tag wants to see all work on that task, not only what
    // was done in this shell.
    let current_tags = match &current {
        Some(session) if options.session.is_none() && !is_everywhere => {
            tags::current(&trops_dir()?, session)?
        }
        _ => Vec::new(),
    };
    let is_by_current_tags = !current_tags.is_empty();
    // Nothing says which work to show, so it is all that belongs to this session.
    let is_by_default = options.session.is_none() && !is_everywhere;
    let is_connected = options.ssh || (is_by_default && !is_by_current_tags);
    let session = match (options.session, current.clone()) {
        (Some(session), _) => {
            if !logs.iter().any(|log| log.records[0].id.session == session) {
                return Err(format!("there is no session {session}").into());
            }
            Some(session)
        }
        (None, _) if is_everywhere || is_by_current_tags => None,
        (None, Some(session)) => Some(session),
        (None, None) => {
            let last = newest
                .clone()
                .ok_or("nothing was recorded yet. Run trops on first")?;
            Some(last)
        }
    };
    let sessions = session.clone().map(|session| match is_connected {
        true => connected::sessions(&logs, &session),
        false => HashSet::from([session]),
    });
    let (zone, now) = (TimeZone::system(), session::now());
    let (since, until) = period(options.since, options.until, now, &zone)?;
    let filter = Filter {
        sessions,
        records: None,
        tags: match options.tag {
            Some(tag) => vec![tag.into()],
            None => current_tags,
        },
        host: options.host.map(String::from),
        by: options.by,
        since,
        until,
        limit: match options.limit {
            Some(limit) => Some(limit.get()),
            None => has_usual_limit.then_some(ROWS_BY_DEFAULT),
        },
        all: options.all || options.small,
    };
    if options.requests {
        print_requests(&logs, &filter, zone, form)?;
        return Ok(Left::Quit);
    }
    let view = view::select(&logs, &filter);
    if print_rows(&logs, &view.rows, zone, form, browser)? == Left::Reload {
        return Ok(Left::Reload);
    }
    if is_by_current_tags {
        let names = filter.tags.join(" or ");
        errln!("This is the work with {names} from all sessions.");
        warn_of_other_rows(&logs, current.clone(), &filter);
    }
    if is_by_default
        && let Some(session) = &session
        && view
            .rows
            .iter()
            .any(|row| row.record.id.session != *session)
    {
        match &current {
            Some(_) => errln!(
                "This is the work of this session and of the ones connected to it. Use --this-session to see only this session."
            ),
            None => errln!(
                "This is the work of session {session} and of the ones connected to it. Use --session {session} to see only that session."
            ),
        }
    }
    // The usual limit is not one that the user chose.
    let filter = Filter {
        limit: options.limit.map(NonZeroUsize::get),
        ..filter
    };
    // The rows of this session were counted already.
    let is_new =
        |row: &Row| !is_by_current_tags || Some(&row.record.id.session) != current.as_ref();
    if let Some(untagged) = untagged::find(&logs, &filter, &view.rows, current.as_ref(), is_new) {
        errln!("{untagged}");
    }
    match view.earlier {
        0 => {}
        earlier if has_usual_limit && options.limit.is_none() => {
            let rows = match earlier {
                1 => "One earlier row is".to_owned(),
                earlier => format!("{earlier} earlier rows are"),
            };
            errln!("{rows} not shown. Use --limit <NUMBER> to see more.");
        }
        earlier => warn_of_earlier(earlier),
    }
    match view.hidden {
        0 => {}
        1 => errln!("One small command is not shown. Use --small to see it."),
        hidden => errln!("{hidden} small commands are not shown. Use --small to see them."),
    }
    // Otherwise it would come every time on hosts that do not share their
    // records. `trops status` says it too.
    if options.ssh
        && let Some(sessions) = &filter.sessions
    {
        if sessions.len() == 1 {
            errln!("No other work is connected to this session, as far as the records here say.");
        }
        for id in connected::missing(&logs, sessions) {
            errln!(
                "The records of session {id}, where a login with SSH came from, are not here. They come with a sync, if both hosts share their records."
            );
        }
    }
    warn_of_unreadable(&logs);
    Ok(Left::Quit)
}

/// What the next sync sends.
fn run_unsent(
    options: LogOptions,
    form: Form,
    browser: &mut Browser,
) -> Result<Left, Box<dyn Error>> {
    let dir = trops_dir()?;
    // Finds out whether trops is set up.
    setup::host(&dir)?;
    if !Repo::new(dir.repo()).is_shared() {
        return Err(
            "there is no shared repository, so nothing is sent. All records stay on this host"
                .into(),
        );
    }
    // First, so that the logs have all of these records.
    let waiting = sync::waiting(&dir)?;
    let logs = history::logs(&dir)?;
    if let Some(session) = &options.session
        && !logs.iter().any(|log| log.id() == session)
    {
        return Err(format!("there is no session {session}").into());
    }
    let is_part = options.session.is_some()
        || options.tag.is_some()
        || options.by.is_some()
        || options.since.is_some()
        || options.until.is_some();
    let (zone, now) = (TimeZone::system(), session::now());
    let (since, until) = period(options.since, options.until, now, &zone)?;
    let filter = Filter {
        sessions: options.session.map(|session| HashSet::from([session])),
        records: Some(waiting.ids.clone()),
        tags: options.tag.into_iter().map(String::from).collect(),
        by: options.by,
        since,
        until,
        limit: options.limit.map(NonZeroUsize::get),
        all: true,
        ..Filter::default()
    };
    let view = view::select(&logs, &filter);
    if waiting.count > 0 {
        if print_rows(&logs, &view.rows, zone, form, browser)? == Left::Reload {
            return Ok(Left::Reload);
        }
        warn_of_earlier(view.earlier);
    }
    // All of it can have been sent since the list was opened.
    browser.close();

    let wait = match waiting.count {
        0 => {
            errln!(
                "{}",
                match deletion::is_unsent(&dir)? {
                    true => "All records were sent. Only a deletion is left to send.",
                    false => "All records were sent.",
                }
            );
            return Ok(Left::Quit);
        }
        1 => "1 record waits to be sent".to_owned(),
        count => format!("{count} records wait to be sent"),
    };
    if is_part {
        errln!("This is only a part. In all, {wait}.");
    } else {
        match without_row(&logs, &waiting) {
            None => errln!("{wait}."),
            Some(others) => errln!("{wait}. Not in this list: {others}."),
        }
    }
    let with_output = view.rows.iter().filter(|row| !row.outputs.is_empty());
    let with_output: Vec<String> = with_output.map(|row| row.record.id.to_string()).collect();
    if !with_output.is_empty() {
        errln!(
            "The kept output of these is sent too: {}. To read it: trops show <ID> --output",
            some_of(with_output)
        );
    }
    if !sync::is_allowed(&dir)? {
        errln!(
            "Nothing is sent before you allow it. trops sync shows what it would send, and asks."
        );
    } else if sync::is_automatic(&dir)? {
        errln!(
            "New records are sent by themselves. To send only by hand: trops setup --sync manual"
        );
    } else {
        errln!("trops sync sends this.");
    }
    warn_of_unreadable(&logs);
    Ok(Left::Quit)
}

/// The records that are sent without a row of their own in the log, such as `the
/// start of 2 sessions and 1 change of tags`.
fn without_row(logs: &[Log], waiting: &sync::Waiting) -> Option<String> {
    let (mut sessions, mut tags, mut requests, mut with_row) = (0, 0, 0, 0);
    let records = logs.iter().flat_map(|log| &log.records);
    for record in records.filter(|record| waiting.ids.contains(&record.id)) {
        match &record.details {
            Details::Session(_) => sessions += 1,
            Details::Tag(_) => tags += 1,
            Details::Request(request) if request.text.is_none() => requests += 1,
            _ => with_row += 1,
        }
    }
    let others = waiting.count - (sessions + tags + requests + with_row).min(waiting.count);
    let parts = [
        (
            sessions,
            format!("the start of {}", counted(sessions, "session")),
        ),
        (tags, format!("{} of tags", counted(tags, "change"))),
        (
            requests,
            format!("{} without its words", counted(requests, "request")),
        ),
        (
            others,
            format!("{} that cannot be read", counted(others, "line")),
        ),
    ];
    let parts: Vec<String> = parts
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(_, text)| text)
        .collect();
    joined(parts)
}

/// Such as `a, b and c`.
fn joined(mut parts: Vec<String>) -> Option<String> {
    let last = parts.pop()?;
    Some(match parts.as_slice() {
        [] => last,
        parts => format!("{} and {last}", parts.join(", ")),
    })
}

/// The usual limit counts here too. A request is much more than a row, so it
/// goes back far enough.
fn print_requests(
    logs: &[Log],
    filter: &Filter,
    zone: TimeZone,
    form: Form,
) -> Result<(), Box<dyn Error>> {
    let (requests, earlier) = requests::select(logs, filter);
    if requests.is_empty() {
        errln!("No requests to an AI tool were recorded there.");
    } else if matches!(form, Form::Json) {
        print(&requests::json(&requests, &zone)?)?;
    } else {
        print(&requests::table(&requests, &table_style(logs, zone)?))?;
    }
    match earlier {
        0 => {}
        1 => errln!("One earlier request is not shown. Use --limit <NUMBER> to see more."),
        earlier => {
            errln!("{earlier} earlier requests are not shown. Use --limit <NUMBER> to see more.")
        }
    }
    warn_of_unreadable(logs);
    Ok(())
}

/// The logs of all hosts. For another host, the newest ones are fetched first,
/// as `trops log` does.
fn logs_with(dir: &TropsDir, host: Option<&Name>) -> Result<Vec<Log>, Box<dyn Error>> {
    if host.is_some()
        && let Err(error) = sync::start(dir)
    {
        errln!("trops: cannot sync: {error}");
    }
    Ok(history::logs(dir)?)
}

/// Those of the given host, or the current one.
fn roots(dir: &TropsDir, logs: &[Log], host: Option<&Name>) -> Result<Vec<Root>, Box<dyn Error>> {
    Ok(match host {
        Some(host) => other_host::roots(logs, host)?,
        None => vec![current_root(dir)?],
    })
}

fn path_on(path: &Path, host: Option<&Name>) -> std::io::Result<PathBuf> {
    match host {
        Some(_) => other_host::full_path(path),
        None => full_path(path),
    }
}

/// Says whose records follow, if a host has several workspaces.
fn heading(host: Option<&Name>, roots: &[Root], root: &Root) -> String {
    if host.is_some() && other_host::has_workspaces(roots) {
        format!("Records of {}:\n", root.folder())
    } else {
        String::new()
    }
}

/// `trops files --check`. The rows only choose the files. Each one is compared
/// with its last version, whoever recorded it.
fn run_check(
    dir: &TropsDir,
    logs: &[Log],
    rows: &[Row],
    path: Option<&Path>,
    removed: &Removed,
    json: bool,
) -> Result<ExitCode, Box<dyn Error>> {
    warn_of_other_host(dir)?;
    let root = current_root(dir)?;
    let last = versions::last_of_each(logs, &root);
    // A wrong path must not look like one where nothing changed.
    if let Some(path) = path {
        let shown = path.display();
        let files = last.keys().map(Path::new);
        let below: Vec<&Path> = files.filter(|file| file.starts_with(path)).collect();
        if below.is_empty() {
            return Err(format!(
                "nothing was recorded at or below {shown}. To record a file: trops add"
            )
            .into());
        }
        if below.iter().all(|file| removed.contains(file)) {
            return Err(format!(
                "{shown} is not checked, because it is not recorded any more. To record it again: trops add"
            )
            .into());
        }
    }
    let of_root = |row: &&Row| versions::is_session_of(row.session, &root);
    let rows: Vec<Row> = rows.iter().filter(of_root).cloned().collect();
    let mut files: Vec<_> = file_list::list(&rows, path, removed)
        .into_iter()
        .filter(|file| !file.removed)
        .filter_map(|file| last.get(file.path))
        .collect();
    files.sort_by_key(|entry| {
        let id = &entry.record.id;
        (entry.record.time, id.session.to_string(), id.number)
    });
    let report = check::check(&files, &rules_for_one(dir, home().as_deref())?);
    let findings = &report.findings;
    if json {
        print(&check::json(findings)?)?;
    } else if !findings.is_empty() {
        let style = Style {
            width: None,
            zone: TimeZone::system(),
            now: session::now(),
            near: None,
        };
        print(&check::table(findings, &style))?;
    }

    let unreadable = report.unreadable();
    match files.len() {
        0 => errln!("There is no file to check."),
        _ if !findings.is_empty() => {}
        1 => errln!("The file is as it was recorded."),
        number => errln!("All {number} files are as they were recorded."),
    }
    match report.without_content {
        0 => {}
        1 => errln!(
            "The content of one file was not compared, because it was not recorded or is secret. Only its owner, group and mode were."
        ),
        number => errln!(
            "The content of {number} files was not compared, because it was not recorded or is secret. Only their owner, group and mode were."
        ),
    }
    warn_of_unreadable(logs.iter().filter(|log| versions::is_of(log, &root)));
    if unreadable > 0 {
        let files = match unreadable {
            1 => "one file".to_owned(),
            number => format!("{number} files"),
        };
        return Err(format!(
            "{files} could not be read, so trops cannot tell whether anything changed there. It does not use sudo for this"
        )
        .into());
    }
    Ok(match findings.is_empty() {
        true => ExitCode::SUCCESS,
        false => ExitCode::from(1),
    })
}

/// The history of one file.
fn run_file_log(
    file: &Path,
    options: &LogOptions,
    browser: &mut Browser,
) -> Result<Left, Box<dyn Error>> {
    let dir = trops_dir()?;
    let host = options.host.as_ref();
    let logs = history::logs(&dir)?;
    let roots = roots(&dir, &logs, host)?;
    let path = path_on(file, host)?;
    let histories: Vec<History> = roots
        .iter()
        .map(|root| match host {
            // Each root has a table of its own.
            Some(_) => History::new(&logs, root, &path),
            None => History::with_others(&logs, root, &path),
        })
        .collect();
    if histories.iter().all(|history| history.entries.is_empty()) {
        return Err(match host {
            Some(host) => ShowError::NeverRecordedThere {
                path,
                host: host.to_string(),
            },
            None => ShowError::NeverRecorded(path),
        }
        .into());
    }
    let (zone, now) = (TimeZone::system(), session::now());
    let (since, until) = period(options.since, options.until, now, &zone)?;
    let filter = Filter {
        sessions: options.session.clone().map(|id| HashSet::from([id])),
        tags: options.tag.clone().map(String::from).into_iter().collect(),
        by: options.by,
        since,
        until,
        all: true,
        ..Filter::default()
    };
    // One row for each change, with the tags of its command.
    let mut tags = HashMap::new();
    for row in view::select(&logs, &filter).rows {
        for (record, _) in row.files {
            tags.insert(&record.id, row.tags.clone());
        }
    }
    let entries = histories.iter().flat_map(|history| &history.entries);
    let mut rows: Vec<Row> = entries
        .filter_map(|entry| {
            // It is shown if one of its records is wanted.
            let found = entry.records().filter_map(|record| tags.remove(&record.id));
            let mut tags = found.collect::<Vec<Vec<String>>>();
            let mut all_tags = (!tags.is_empty()).then(|| tags.swap_remove(0))?;
            for tag in tags.into_iter().flatten() {
                if !all_tags.contains(&tag) {
                    all_tags.push(tag);
                }
            }
            Some(Row {
                record: entry.record,
                session: entry.session,
                is_from_elsewhere: false,
                tags: all_tags,
                files: vec![(entry.record, entry.file)],
                outputs: Vec::new(),
            })
        })
        .collect();
    if roots.len() > 1 {
        rows.sort_by_key(|row| row.record.time);
    }
    let limit = options.limit.map_or(rows.len(), NonZeroUsize::get);
    let earlier = rows.len().saturating_sub(limit);
    rows.drain(..earlier);

    let repo = Repo::new(dir.repo());
    if rows.is_empty() {
        browser.close();
        errln!("Nothing to show.");
    } else if options.json {
        let diff = |file: &_| {
            let diff = options.diff.then(|| show::file_diff(file, &repo));
            diff.transpose()
        };
        let entries = histories.iter().flat_map(|history| &history.entries);
        let entries = entries.filter(|entry| !entry.also.is_empty());
        let also = entries.map(|entry| {
            let also = entry.also.iter().map(|also| also.shown_id());
            (&entry.record.id, also.collect())
        });
        print(&export::json(&rows, &also.collect(), diff, |_| Ok(None))?)?;
    } else {
        let style = Style {
            width: terminal_size::terminal_size().map(|(width, _)| width.0.into()),
            zone,
            now,
            near: current_session()?.or_else(|| history::newest(&logs)),
        };
        let (repo, show) = (&repo, &show_style());
        let of_histories: Vec<Vec<Row>> = histories
            .iter()
            .map(|history| {
                let entries = history.entries.iter();
                let ids: HashSet<&RecordId> = entries.map(|entry| &entry.record.id).collect();
                let is_in = |row: &&Row| ids.contains(&row.record.id);
                rows.iter().filter(is_in).cloned().collect()
            })
            .collect();
        let parts = roots.iter().zip(&histories).zip(&of_histories);
        let parts = parts.filter(|(_, rows)| !rows.is_empty());
        let part = |name, history, rows| Part {
            name,
            history,
            rows,
        };
        if options.interactive {
            let has_names = host.is_some() && other_host::has_workspaces(&roots);
            let parts: Vec<Part> = parts
                .map(|((root, history), rows)| {
                    let name = if has_names {
                        root.folder()
                    } else {
                        String::new()
                    };
                    part(name, history, rows)
                })
                .collect();
            let (lines, steps) = versions::lines_to_choose(&parts, &style);
            let details = |line: usize| {
                let text = versions::details(&logs, &steps[line], &dir, show);
                text.unwrap_or_else(|error| format!("trops: {error}"))
            };
            if browser.show(lines, show.colours, details)? == Left::Reload {
                return Ok(Left::Reload);
            }
        } else {
            let diffs = options.diff.then_some(Diffs { repo, style: show });
            let mut tables = Vec::new();
            for ((root, history), rows) in parts {
                let part = part(String::new(), history, rows);
                let table = versions::table(part, &style, diffs.as_ref())?;
                tables.push(heading(host, &roots, root) + &table);
            }
            print(&tables.join("\n"))?;
        }
    }
    if host.is_none() && Removed::load(&dir)?.contains(&path) {
        errln!("This file is not recorded any more. To record it again: trops add");
    }
    let changes: HashSet<&RecordId> = histories
        .iter()
        .flat_map(|history| &history.entries)
        .map(|entry| &entry.record.id)
        .collect();
    let is_of_file = |row: &Row| row.files.iter().any(|(file, _)| changes.contains(&file.id));
    let filter = Filter {
        limit: options.limit.map(NonZeroUsize::get),
        ..filter
    };
    let current = current_session()?;
    if let Some(untagged) = untagged::find(&logs, &filter, &rows, current.as_ref(), is_of_file) {
        errln!("{untagged}");
    }
    warn_of_earlier(earlier);
    warn_of_unreadable(&logs);
    Ok(Left::Quit)
}

/// Work from before the tag was set would otherwise be missed without a word.
fn warn_of_other_rows(logs: &[Log], session: Option<SessionId>, filter: &Filter) {
    let of_session = Filter {
        sessions: session.map(|session| HashSet::from([session])),
        all: filter.all,
        ..Filter::default()
    };
    let rows = view::select(logs, &of_session).rows;
    let is_other = |row: &&Row| !row.tags.iter().any(|tag| filter.tags.contains(tag));
    let names = filter.tags.join(" or ");
    let rows = match rows.iter().filter(is_other).count() {
        0 => return,
        1 => format!("One row of this session without {names} is"),
        others => format!("{others} rows of this session without {names} are"),
    };
    errln!("{rows} not shown. Use --this-session to see this session.");
}

fn warn_of_earlier(earlier: usize) {
    match earlier {
        0 => {}
        1 => errln!("One earlier row is not shown, because of --limit."),
        earlier => errln!("{earlier} earlier rows are not shown, because of --limit."),
    }
}

/// The root of the session of this shell, or the usual one.
fn current_root(dir: &TropsDir) -> Result<Root, Box<dyn Error>> {
    Ok(match current_session()? {
        Some(session) => session::root(dir, &session)?,
        None => setup::existing_root(dir, None)?,
    })
}

fn run_unread(options: LogOptions, browser: &mut Browser) -> Result<(), Box<dyn Error>> {
    let form = Form::of(&options);
    let dir = trops_dir()?;
    let session = required_session()?;
    let tags = match options.tag {
        Some(tag) => vec![String::from(tag)],
        None => tags::current(&dir, &session)?,
    };
    if tags.is_empty() {
        return Err(
            "this session has no tag. Say which one: trops log --unread --tag <tag>".into(),
        );
    }
    let logs = history::logs(&dir)?;
    let filter = Filter {
        all: options.all || options.small,
        ..Filter::default()
    };
    let mut rows = view::select(&logs, &filter).rows;
    // A request is not work that someone has to read.
    let is_request = |row: &Row| matches!(row.record.details, Details::Request(_));
    rows.retain(|row| row.record.id.session != session && !is_request(row));
    let mut state = State::load(&dir, &session)?;
    let limit = options.limit.map(NonZeroUsize::get);
    let left = state.read(&logs, &mut rows, &tags, limit);
    print_rows(&logs, &rows, TimeZone::system(), form, browser)?;
    // Only now, so that nothing is lost if it could not be printed.
    state.save(&dir, &session)?;
    match left {
        0 => {}
        1 => errln!("One more row is unread, because of --limit. Run this again to see it."),
        left => {
            errln!("{left} more rows are unread, because of --limit. Run this again to see them.")
        }
    }
    warn_of_unreadable(&logs);
    Ok(())
}

/// How the rows of the log are shown.
#[derive(Debug, Clone, Copy)]
enum Form {
    Table,
    Json,
    Markdown,
    Interactive,
}

impl Form {
    fn of(options: &LogOptions) -> Self {
        match options {
            LogOptions { json: true, .. } => Self::Json,
            LogOptions { markdown: true, .. } => Self::Markdown,
            LogOptions {
                interactive: true, ..
            } => Self::Interactive,
            _ => Self::Table,
        }
    }
}

fn table_style(logs: &[Log], zone: TimeZone) -> Result<Style, Box<dyn Error>> {
    Ok(Style {
        width: terminal_size::terminal_size().map(|(width, _)| width.0.into()),
        zone,
        now: session::now(),
        near: current_session()?.or_else(|| history::newest(logs)),
    })
}

fn print_rows(
    logs: &[Log],
    rows: &[Row],
    zone: TimeZone,
    form: Form,
    browser: &mut Browser,
) -> Result<Left, Box<dyn Error>> {
    if rows.is_empty() {
        browser.close();
        errln!("Nothing to show.");
        return Ok(Left::Quit);
    }
    match form {
        Form::Table => print(&table(rows, &table_style(logs, zone)?))?,
        Form::Json => {
            let no_diff = |_: &_| Ok::<_, serde_json::Error>(None);
            print(&export::json(rows, &HashMap::new(), no_diff, |_| Ok(None))?)?;
        }
        Form::Markdown => print(&export::markdown(rows, &zone))?,
        Form::Interactive => {
            let (dir, show_style) = (trops_dir()?, show_style());
            let details = |row: usize| {
                let text = show::record(logs, &rows[row], &dir, &show_style, true);
                text.unwrap_or_else(|error| format!("trops: {error}"))
            };
            let lines = lines_to_choose(rows, &table_style(logs, zone)?);
            return Ok(browser.show(lines, show_style.colours, details)?);
        }
    }
    Ok(Left::Quit)
}

fn warn_of_unreadable<'a>(logs: impl IntoIterator<Item = &'a Log>) {
    let unreadable: usize = logs.into_iter().map(|log| log.unreadable.len()).sum();
    if unreadable > 0 {
        errln!("trops: {unreadable} lines in the logs could not be read.");
    }
}

/// A number, or a whole ID. Anything else is a file.
fn is_record(text: &str) -> bool {
    text.parse::<u64>().is_ok() || text.parse::<RecordId>().is_ok()
}

/// The histories of a file on another host, one for each of its roots.
fn histories_of_host<'a>(
    dir: &TropsDir,
    logs: &'a [Log],
    host: &Name,
    path: &Path,
) -> Result<Vec<(Root, History<'a>)>, Box<dyn Error>> {
    let roots = roots(dir, logs, Some(host))?.into_iter();
    Ok(roots
        .map(|root| {
            let history = History::new(logs, &root, path);
            (root, history)
        })
        .collect())
}

fn run_show_file(
    file: &Path,
    version: Option<&str>,
    host: Option<&Name>,
) -> Result<(), Box<dyn Error>> {
    let dir = trops_dir()?;
    let logs = logs_with(&dir, host)?;
    let path = path_on(file, host)?;
    if let Some(host) = host {
        let histories = histories_of_host(&dir, &logs, host, &path)?;
        let style = show_style();
        let content = show::content_of_host(&dir, host, &histories, &path, version, &style)?;
        return print_content(&content);
    }
    // The same versions as in `trops log <file>`.
    let history = History::with_others(&logs, &current_root(&dir)?, &path);
    if history.entries.is_empty() && version.is_none() {
        // It can be meant as an ID.
        let what = diff::visible(&file.to_string_lossy());
        return Err(format!(
            "{what} is neither the ID of a record nor a file that was recorded. To see them: trops log, trops files"
        )
        .into());
    }
    let content = show::content(&dir, &history, &path, version, &show_style())?;
    print_content(&content)
}

fn print_content(content: &show::Content) -> Result<(), Box<dyn Error>> {
    print_bytes(io::stdout(), &content.bytes)?;
    for note in &content.notes {
        errln!("{note}");
    }
    Ok(())
}

fn run_show(record: &str, output: bool, json: bool) -> Result<(), Box<dyn Error>> {
    let dir = trops_dir()?;
    let logs = history::logs(&dir)?;
    let id: RecordId = match record.parse() {
        // The same session as in `trops log`.
        Ok(number) => RecordId {
            session: current_session()?
                .or_else(|| history::newest(&logs))
                .ok_or("nothing was recorded yet. Run trops on first")?,
            number,
        },
        Err(_) => record.parse()?,
    };
    let row = view::find(&logs, &id).ok_or(ShowError::NotFound(id))?;
    let repo = Repo::new(dir.repo());
    let text = if json {
        let text = |of: &Output| output.then(|| show::output_text(of, &repo)).transpose();
        export::json(
            &[row],
            &HashMap::new(),
            |file| show::file_diff(file, &repo).map(Some),
            text,
        )?
    } else {
        show::record(&logs, &row, &dir, &show_style(), output)?
    };
    print(&text)?;
    Ok(())
}

/// Takes the output from the window, and asks before it is kept.
fn run_capture_last() -> Result<(), Box<dyn Error>> {
    let (dir, session) = (trops_dir()?, required_session()?);
    let contents = session_log::read(&dir.live_log(&session))?;
    let commands = contents.records.iter().rev();
    let commands = commands.filter_map(|record| match &record.details {
        Details::Command(command) => Some((&record.id, command.command.as_str())),
        _ => None,
    });
    // Looking at the log, or a first try, does not make it another command.
    let mut later = Vec::new();
    let mut last = None;
    for (id, command) in commands {
        if command.starts_with("trops ") {
            later.push(command);
        } else {
            last = Some((id, command));
            break;
        }
    }
    let (id, command) = last.ok_or("no command was recorded in this session yet")?;

    let shown = diff::visible(command);
    let again = format!("Run it again with: trops capture -- {shown}");
    let pane = match (env::var("TMUX"), env::var("TMUX_PANE")) {
        (Ok(_), Ok(pane)) => tmux::pane(&pane)?,
        _ => return Err(format!("--last works only inside tmux. {again}").into()),
    };
    let prompt_lines = env::var("TROPS_PROMPT_LINES").ok();
    let prompt_lines = prompt_lines.and_then(|lines| lines.trim().parse().ok());
    let text = tmux::output_of(&pane, command, &later, prompt_lines.unwrap_or(1).max(1));
    let text = text.ok_or_else(|| format!("the output was not found in this window. {again}"))?;
    if text.is_empty() {
        return Err(format!("the last command printed nothing: {shown}").into());
    }

    let limit = Config::read(&dir.config())?.output.max_bytes;
    let mut copy = output::copy(limit);
    copy.add(text.as_bytes());
    let text = output::Text::new(copy, limit);
    outln!("Output of: {shown}\n");
    outln!("{}", beginning_and_end(&text.text));
    if !std::io::stdin().is_terminal() {
        return Err("the output was not kept, because there is no terminal to ask in".into());
    }
    if !ask("Keep this output?")? {
        outln!("Not kept.");
        return Ok(());
    }
    output::record(&dir, &session::actor(&dir, &session)?, id, text)?;
    outln!("Kept. To see it: trops show {id} --output");
    Ok(())
}

/// Only for a terminal. Without a clear yes, it is a no.
fn ask(question: &str) -> io::Result<bool> {
    print_to(io::stderr(), &format!("{question} [y/N] "))?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(matches!(answer.trim().to_lowercase().as_str(), "y" | "yes"))
}

/// Enough to recognize a text, without filling the window again.
fn beginning_and_end(text: &str) -> String {
    const EACH: usize = 10;
    let lines: Vec<String> = text.lines().map(diff::visible).collect();
    if lines.len() <= 2 * EACH + 1 {
        return lines.join("\n") + "\n";
    }
    let between = lines.len() - 2 * EACH;
    format!(
        "{}\n... {between} more lines ...\n{}\n",
        lines[..EACH].join("\n"),
        lines[lines.len() - EACH..].join("\n")
    )
}

fn run_status(on: bool) -> Result<(), Box<dyn Error>> {
    let dir = trops_dir()?;
    let session = current_session()?;
    let current = session.clone();
    let mut fields = Vec::new();
    let workspace = |name: Option<&str>| name.unwrap_or("none").to_owned();
    // The work of an AI is recorded by hooks, so no shell has to be on.
    let actor = session.as_ref().map(|id| session::actor(&dir, id));
    let ai = match actor {
        Some(Ok(Actor::Ai { tool })) => Some(tool),
        _ => None,
    };
    let is_ai = ai.is_some();
    if let (true, Some(session)) = (on || is_ai, &session) {
        let contents = session_log::read(&dir.live_log(session))?;
        let first = contents.records.first().ok_or("the log is empty")?;
        let start = first.time.to_zoned_datetime(TimeZone::system());
        let start = start.strftime("%Y-%m-%d %H:%M");
        fields.push(("Recording", "on".to_owned()));
        fields.push(("Session", format!("{session}, since {start}")));
        if let Some(tool) = ai {
            fields.push(("By", format!("AI ({tool})")));
        }
        fields.push(("Records", contents.records.len().to_string()));
        let logs = history::logs(&dir)?;
        let tags = tags::of_session(&dir, &logs, session)?;
        match tags.new.as_slice() {
            [] => fields.push(("Tags", "none".to_owned())),
            tags => fields.push(("Tags", tags.join(", "))),
        }
        if !tags.earlier.is_empty() {
            fields.push(("Old tags", tags.earlier.join(", ")));
        }
        let root = session::root(&dir, session)?;
        fields.push((
            "Workspace",
            workspace(root.workspace.as_ref().map(AsRef::as_ref)),
        ));
        fields.push(("Host", root.host.to_string()));
        if let Details::Session(Session {
            ssh_from: Some(from),
            ..
        }) = &first.details
        {
            fields.push(("SSH from", connected::origin(&logs, from)));
        }
        fields.extend(unchecked_files(&dir, session).map(|text| ("Files", text)));
    } else {
        // Also finds out whether trops is set up.
        let host = setup::host(&dir)?;
        let advice = "off in this shell. Run trops on to start";
        fields.push(("Recording", advice.to_owned()));
        if let Some(session) = session {
            fields.push((
                "Session",
                format!("{session}, of the shell that started this one"),
            ));
        }
        fields.push(("Host", host.to_string()));
    }
    fields.push(("Directory", dir.path().display().to_string()));
    fields.extend(sync_state(&dir)?);
    // Nothing is passed on for an AI.
    if !is_ai {
        fields.push(("SSH", ssh_state(on).to_owned()));
    }
    for (name, value) in fields {
        outln!("{:<11}{value}", format!("{name}:"));
    }
    warn_of_other_host(&dir)?;
    if deletion::is_unfinished(&dir)? {
        errln!(
            "trops: warning: the deletion of some records was stopped. To finish it, run the same trops remove again."
        );
    }
    if has_old_setup(on) {
        errln!("trops: warning: {OLD_SETUP}");
    }
    for plugin in [Plugin::load(&dir), Plugin::load_antigravity(&dir)]
        .into_iter()
        .flatten()
    {
        if let Some(problem) = plugin.problem() {
            errln!("trops: warning: {problem}");
        }
    }
    if let Some(notice) = AntigravityNotice::load(&dir) {
        errln!("trops: warning: {}", notice.message);
    }
    print_ai_sessions(&dir, current.as_ref())
}

/// Which recorded files are not looked at around each command. This is the only
/// place that says so, because it would disturb after a command. Nothing if all
/// of them are, or if this is not known.
fn unchecked_files(dir: &TropsDir, session: &SessionId) -> Option<String> {
    let settings = Config::read(&dir.config()).ok()?.recorded_files;
    if !settings.check {
        return Some("recorded ones are only checked if a command names them (config.toml)".into());
    }
    let list = RecordedFiles::load(dir, session).ok()?;
    let mut parts = Vec::new();
    if list.is_cut() {
        parts.push(format!(
            "only the {} that changed last are checked around each command",
            recorded_files::LIMIT
        ));
    }
    let busy = list.files().iter().filter(|(_, file)| file.is_busy());
    let mut busy: Vec<String> = busy
        .map(|(path, _)| changes::quoted_path(path.as_ref()))
        .collect();
    if !busy.is_empty() {
        const SHOWN: usize = 3;
        busy.sort_unstable();
        let count = busy.len();
        let more = match count.saturating_sub(SHOWN) {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        busy.truncate(SHOWN);
        let (them, change) = if count == 1 {
            ("it", "changes")
        } else {
            ("them", "change")
        };
        parts.push(format!(
            "{count} {change} all the time and {} only checked if a command names {them}: {}{more} (to check again: trops add)",
            if count == 1 { "is" } else { "are" },
            busy.join(" ")
        ));
    }
    let on_network = list.files().values();
    let on_network = on_network.filter(|file| file.on_network_disk == Some(true));
    let on_network = on_network.count();
    if on_network > 0 && !settings.on_network_disks {
        parts.push(format!(
            "{on_network} on a network disk are only checked if a command names them"
        ));
    }
    (!parts.is_empty()).then(|| parts.join("; "))
}

/// An earlier version, or another host, can have given a tag to all records of
/// this session. It is not among those that are set, but new records get it.
fn warn_of_lasting_tags(
    dir: &TropsDir,
    session: &SessionId,
    set: &[String],
) -> Result<(), Box<dyn Error>> {
    let tags = tags::of_session(dir, &history::logs(dir)?, session)?;
    for tag in tags.new.iter().filter(|tag| !set.contains(tag)) {
        errln!(
            "New records also get {tag}, because it was given to the whole session. To remove it: trops tag --id {session} --remove '{tag}'"
        );
    }
    Ok(())
}

/// So that a person can find the session of a running AI, and tag it.
fn print_ai_sessions(dir: &TropsDir, current: Option<&SessionId>) -> Result<(), Box<dyn Error>> {
    const LIMIT: usize = 5;
    let mut sessions = running::ai_sessions(dir, session::now())?;
    sessions.retain(|session| Some(&session.id) != current);
    if sessions.is_empty() {
        return Ok(());
    }
    let older = sessions.len().saturating_sub(LIMIT);
    let time = |time: Timestamp| {
        let time = time.to_zoned_datetime(TimeZone::system());
        time.strftime("%Y-%m-%d %H:%M").to_string()
    };
    let header = ["ID", "TOOL", "STARTED", "LAST RECORD", "TAGS", "DIRECTORY"];
    let mut rows = vec![header.map(str::to_owned)];
    rows.extend(sessions.into_iter().take(LIMIT).map(|session| {
        let tags = match session.tags.as_slice() {
            [] => "none".to_owned(),
            tags => tags.join(", "),
        };
        [
            session.id.to_string(),
            session.tool,
            time(session.started),
            time(session.last),
            tags,
            session.cwd.unwrap_or_default(),
        ]
    }));
    let widths: [usize; 6] = std::array::from_fn(|column| {
        let widths = rows.iter().map(|row| row[column].chars().count());
        widths.max().unwrap_or(0)
    });
    outln!("\nAI sessions on this host in the last 12 hours:");
    for row in &rows {
        let cells = row.iter().zip(widths);
        let line: String = cells
            .map(|(cell, width)| format!("{cell:<width$}  "))
            .collect();
        outln!("  {}", line.trim_end());
    }
    match older {
        0 => {}
        1 => outln!("  One older session is not shown."),
        older => outln!("  {older} older sessions are not shown."),
    }
    outln!("To tag one: trops tag --id <ID> '<tag>'");
    Ok(())
}

/// The exit code is that of the command, so trops can stand in front of any
/// command.
fn run_capture(command: &[OsString]) -> Result<ExitCode, Box<dyn Error>> {
    let (dir, session) = (trops_dir()?, required_session()?);
    let limit = Config::read(&dir.config())?.output.max_bytes;
    // Asked now, because the shell can be gone when the command ends.
    let own = match hooked::is_hooked(&dir, &session) {
        Ok(true) => None,
        Ok(false) => Some(OwnRecord::start(&dir, &session, command)),
        Err(error) => {
            errln!("trops: cannot tell whether this command is recorded: {error}");
            None
        }
    };
    let mut copy = output::copy(limit);
    let code = match capture::run(command, &mut copy) {
        Ok(code) => code,
        Err(error) => {
            let name = command[0].to_string_lossy();
            errln!("trops: cannot run {name}: {error}");
            // As in a shell.
            let code = match error.kind() {
                std::io::ErrorKind::NotFound => 127,
                _ => 126,
            };
            if let Some(own) = own {
                own.end(code, None);
            }
            return Ok(ExitCode::from(code));
        }
    };
    let code = u8::try_from(code).unwrap_or(1);
    let text = output::Text::new(copy, limit);
    if let Some(own) = own {
        own.end(code, Some(text));
    } else if let Err(error) = output::wait(&dir, &session, text) {
        errln!("trops: the output was not kept: {error}");
    }
    Ok(ExitCode::from(code))
}

/// The record that `trops capture` writes when no hook does. A problem with it
/// is only a warning, because the command itself has to go on.
struct OwnRecord<'a> {
    dir: &'a TropsDir,
    session: &'a SessionId,
    command: Vec<String>,
    line: String,
    cwd: PathBuf,
    /// Why the files were not looked at.
    before: Result<(), ChangesError>,
    start: Instant,
}

impl<'a> OwnRecord<'a> {
    fn start(dir: &'a TropsDir, session: &'a SessionId, command: &[OsString]) -> Self {
        let words = command.iter().map(|word| word.to_string_lossy().into());
        let command: Vec<String> = words.collect();
        let line = format!("trops capture -- {}", command_line::quoted(&command));
        let cwd = env::current_dir().or_else(|_| env::var_os("PWD").map(PathBuf::from).ok_or(()));
        let cwd = cwd.unwrap_or_default();
        Self {
            before: Self::changes(dir, session).before(&line, &cwd),
            dir,
            session,
            command,
            line,
            cwd,
            start: Instant::now(),
        }
    }

    fn changes(dir: &'a TropsDir, session: &'a SessionId) -> Changes<'a> {
        Changes {
            key: Key::capture(),
            ..changes(dir, session)
        }
    }

    fn end(self, code: u8, output: Option<output::Text>) {
        let ms = u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX);
        let changes = Self::changes(self.dir, self.session);
        let recorded = || -> Result<_, SessionError> {
            let actor = session::actor(self.dir, self.session)?;
            let command = record::Command {
                cwd: self.cwd.to_string_lossy().into_owned(),
                command: self.line.clone(),
                exit: code.into(),
                ms: Some(ms),
            };
            let session = self.session.clone();
            let id = session::record_command(self.dir, session, actor.clone(), command)?;
            Ok((actor, id))
        };
        let (actor, id) = match recorded() {
            Ok(recorded) => recorded,
            Err(error) => {
                errln!("trops: this command was not recorded: {error}");
                let _ = changes.clean_up();
                return;
            }
        };
        if let Err(error) = hooked::note_captured(self.dir, self.session, &self.command) {
            errln!("trops: a hook may record this command again: {error}");
        }
        // One of them must not stop the other.
        let files = self
            .before
            .and_then(|()| changes.after(&self.line, &self.cwd, code.into(), &actor, &id));
        match files {
            Ok(told) => {
                let busy = told.about_busy_files();
                let reason = told.root_cannot_run.map(|reason| reason.to_string());
                for message in busy.into_iter().chain(reason) {
                    errln!("trops: {message}");
                }
            }
            Err(error) => errln!("trops: the changed files were not recorded: {error}"),
        }
        let _ = changes.clean_up();
        if let Some(output) = output
            && let Err(error) = output::record(self.dir, &actor, &id, output)
        {
            errln!("trops: the output was not kept: {error}");
        }
        // As after any other record, without a message.
        let _ = sync::start_sending(self.dir);
    }
}

fn show_style() -> show::Style {
    let terminal = std::io::stdout().is_terminal();
    show::Style {
        zone: TimeZone::system(),
        terminal,
        colours: terminal && env::var_os("NO_COLOR").is_none_or(|value| value.is_empty()),
    }
}

/// Like `print!`, but it is fine if the reader stops early, such as `head`.
fn print(text: &str) -> io::Result<()> {
    print_to(io::stdout(), text)
}

fn print_to(to: impl Write, text: &str) -> io::Result<()> {
    print_bytes(to, text.as_bytes())
}

fn print_bytes(mut to: impl Write, bytes: &[u8]) -> io::Result<()> {
    match to.write_all(bytes).and_then(|()| to.flush()) {
        Err(error) if error.kind() != io::ErrorKind::BrokenPipe => Err(error),
        _ => Ok(()),
    }
}

/// For `outln!` and `errln!`. Other problems, such as a full disk, still stop
/// trops, as with `println!`.
fn print_line(name: &str, to: impl Write, text: fmt::Arguments) {
    if let Err(error) = print_to(to, &format!("{text}\n")) {
        panic!("failed printing to {name}: {error}");
    }
}

fn run_sync(yes: bool, dry_run: bool) -> Result<(), Box<dyn Error>> {
    let dir = trops_dir()?;
    // Finds out whether trops is set up.
    setup::host(&dir)?;
    let first = if dry_run {
        Answer::OnlyShow
    } else {
        Answer::None
    };
    let mut done = sync::sync(&dir, false, first)?;
    let mut is_refused = false;
    let mut is_again = false;
    // Without a lock, so that nothing waits for the answer. If more files were
    // recorded meanwhile, this comes again.
    while let Some(unsent) = done.unsent.take() {
        let is_terminal = std::io::stdin().is_terminal();
        let mut list = unsent_list(&unsent, sync::is_automatic(&dir)?);
        if is_again {
            list.insert_str(0, "This has changed in the meantime:\n");
        }
        if dry_run {
            outln!("{list}Nothing was sent.");
            break;
        }
        if yes || !is_terminal {
            print(&list)?;
        } else {
            // Next to the question, wherever the output goes.
            print_to(io::stderr(), &list)?;
        }
        if !yes && !is_terminal {
            is_refused = true;
            break;
        }
        if !yes && !ask("Send this?")? {
            outln!("Nothing was sent.");
            break;
        }
        let next = sync::sync(&dir, false, Answer::Yes(&unsent))?;
        done.sent += next.sent;
        done.received += next.received;
        for root in next.from {
            if !done.from.contains(&root) {
                done.from.push(root);
            }
        }
        done.left_out.extend(next.left_out);
        done.unsent = next.unsent;
        is_again = true;
    }
    outln!("Sent:     {}", records(done.sent));
    let from = match done.from.as_slice() {
        [] => String::new(),
        from => format!(" from {}", from.join(", ")),
    };
    outln!("Received: {}{from}", records(done.received));
    // Otherwise it looks as if the others had sent nothing, although a sync in
    // the background was only faster.
    if done.received == 0 {
        for (root, count) in sync::received_until_now(&dir)? {
            outln!("          {} from {root} already here", records(count));
        }
    }
    for root in done.left_out {
        errln!(
            "trops: {root} was not sent, because another machine uses this name in the shared repository. Its records stay on this host. Start new sessions in your own workspace: trops on <workspace>"
        );
    }
    if is_refused {
        return Err("nothing was sent, because there is no terminal to ask in. A person can run trops sync in a terminal, or allow it with: trops sync --yes".into());
    }
    Ok(())
}

fn records(count: usize) -> String {
    match count {
        1 => "1 record".to_owned(),
        count => format!("{count} records"),
    }
}

/// What a person has to know before the records leave this host.
fn unsent_list(unsent: &Unsent, is_automatic: bool) -> String {
    let files = match unsent.files.len() {
        0 => "no content of files".to_owned(),
        1 => "the content of 1 file, with its earlier versions".to_owned(),
        count => format!("the content of {count} files, with their earlier versions"),
    };
    let mut text = format!(
        "To send to {}, branch {}: {}, and {files}{}\n",
        mask(&unsent.target.url).text,
        unsent.target.branch,
        records(unsent.records),
        if unsent.files.is_empty() { "." } else { ":" },
    );
    for file in &unsent.files {
        text += &format!("  {}", diff::visible(&file.path));
        if let Some(root) = &file.from {
            text += &format!(" (from {})", diff::visible(root));
        }
        text.push('\n');
    }
    if unsent.is_first {
        text +=
            "Everyone who can read this repository can read all of it. It is hard to take back.\n";
        if is_automatic {
            text += "From then on, new records are sent by themselves.\nTo send only by hand: trops setup --sync manual\n";
        }
    }
    text
}

const OLD_SETUP: &str = "this shell still has the setup of another version of trops, so some things may not work here. Open a new terminal, and run trops on there.";

/// Whether the shell was opened before an update of trops. Only the setup of a
/// shell calls trops with `is_setup`, and an older one does not say more.
fn has_old_setup(is_setup: bool) -> bool {
    match env::var(shell::SETUP) {
        Ok(setup) => !shell::is_current(&setup),
        Err(_) => is_setup,
    }
}

fn passes_on() -> bool {
    home().is_some_and(|home| ssh_config::passes_on(&home))
}

/// Whether a login with SSH from this shell turns trops on on the other host.
fn ssh_state(is_on: bool) -> &'static str {
    // The shell setup sets it, if the line was there at `trops on`.
    let is_set = env::var_os(passed_on::VARIABLE).is_some();
    match passes_on() {
        false => "a login does not turn trops on there. Add SendEnv LC_TROPS to ~/.ssh/config",
        true if is_on && !is_set && has_old_setup(true) => {
            "a login does not turn trops on there yet. Open a new terminal, then run trops on"
        }
        true if is_on && !is_set => {
            "a login does not turn trops on there yet. Run trops off, then trops on"
        }
        true => "a login turns trops on there, with the same tags",
    }
}

fn sync_mode(dir: &TropsDir) -> Result<&'static str, Box<dyn Error>> {
    Ok(match Config::read(&dir.config())?.sync.automatic {
        true => "automatic",
        false => "manual",
    })
}

/// Only changes the setting. The rest of a setup could need a workspace, for
/// example.
fn run_sync_mode(mode: SyncMode) -> Result<(), Box<dyn Error>> {
    let dir = trops_dir()?;
    setup::set_automatic(&dir, mode == SyncMode::Automatic)?;
    let is_shared = Repo::new(dir.repo()).is_shared();
    match mode {
        SyncMode::Manual => {
            outln!(
                "The sync is manual now. Records are only sent, and those of other hosts only fetched, when you run trops sync."
            );
            if is_shared {
                outln!("To see what was not sent yet: trops log --unsent");
            }
        }
        SyncMode::Automatic => {
            outln!(
                "The sync is automatic now. New records are sent by themselves after commands, and trops log fetches those of other hosts."
            );
            if is_shared && !sync::is_allowed(&dir)? {
                outln!("Nothing is sent yet. trops sync shows what it would send, and asks first.");
            }
        }
    }
    if !is_shared {
        outln!("There is no shared repository yet, so all records stay on this host.");
    }
    Ok(())
}

/// Where the records are shared, and whether all of them are.
fn sync_state(dir: &TropsDir) -> Result<Vec<(&'static str, String)>, Box<dyn Error>> {
    let repo = Repo::new(dir.repo());
    let Some(remote) = repo.remote()? else {
        return Ok(vec![("Shared", "no, only on this host".to_owned())]);
    };
    let state = sync::State::load(dir);
    let last = match state.done {
        Some(time) => {
            let time = time.to_zoned_datetime(TimeZone::system());
            format!("last {}", time.strftime("%Y-%m-%d %H:%M"))
        }
        None => "never".to_owned(),
    };
    let unsent = match sync::unsent(dir)? {
        0 if deletion::is_unsent(dir)? => "a deletion to send".to_owned(),
        0 => "nothing to send".to_owned(),
        1 => "1 record to send".to_owned(),
        count => format!("{count} records to send"),
    };
    let mut fields = vec![
        ("Shared", mask(&remote).text),
        ("Branch", repo.branch()?),
        ("Sync", format!("{}, {last}, {unsent}", sync_mode(dir)?)),
    ];
    if !sync::is_allowed(dir)? {
        let advice = "not allowed yet. trops sync shows what it would send, and asks";
        fields.push(("Sending", advice.to_owned()));
    }
    if let Some(error) = state.error {
        fields.push(("Failed", error));
    }
    Ok(fields)
}

fn warn_of_other_host(dir: &TropsDir) -> Result<(), Box<dyn Error>> {
    if let Some(other) = setup::other_host(dir)? {
        errln!("trops: warning: {other}.");
    }
    Ok(())
}

fn run_setup(
    workspace: Option<Name>,
    remote: Option<&str>,
    branch: Option<&str>,
    yes: bool,
    mode: Option<SyncMode>,
) -> Result<(), Box<dyn Error>> {
    let dir = trops_dir()?;
    // Before anything is allowed to be sent.
    if mode == Some(SyncMode::Manual) && setup::is_set_up(&dir)? {
        setup::set_automatic(&dir, false)?;
    }
    let done = setup::setup(&dir, workspace, remote, branch, yes)?;
    if let Some(mode) = mode {
        setup::set_automatic(&dir, mode == SyncMode::Automatic)?;
    }
    if done.is_new {
        outln!("trops is set up.");
    } else {
        outln!("trops was already set up.");
    }
    outln!("  Directory: {}", dir.path().display());
    outln!("  Records:   {}", done.root.folder());
    let repo = Repo::new(dir.repo());
    if let Some(remote) = repo.remote()? {
        outln!("  Shared:    {}", mask(&remote).text);
        outln!("  Branch:    {}", repo.branch()?);
        outln!("  Sync:      {}", sync_mode(&dir)?);
    }
    if let Some(old) = done.old_branch {
        outln!(
            "The next trops sync sends all records of this host to this branch. The branch {old} stays as it is."
        );
    }
    if let Some(unsent) = done.allowed {
        print(&unsent_list(&unsent, sync::is_automatic(&dir)?))?;
        outln!("The next trops sync sends this without a question.");
    } else if repo.is_shared() && !sync::is_allowed(&dir)? {
        outln!("Nothing is sent yet. trops sync shows what it would send, and asks first.");
    }
    let config = Config::read(&dir.config())?;
    if done.is_new && config.requests.first_line {
        outln!(
            "The first line of each request to an AI is kept, with its secrets masked. To turn that off, set first_line = false in {}.",
            dir.config().display()
        );
    }
    if !passes_on() {
        outln!(
            "A login with SSH does not turn trops on on the other host. If you want that, add SendEnv LC_TROPS to ~/.ssh/config. The hosts that you log in to then get the ID of your session and its tags."
        );
    }
    warn_of_other_host(&dir)?;
    if let Some(reason) = done.unchecked {
        errln!(
            "trops: could not find out whether another machine already uses {}. The first trops sync will. The reason: {reason}",
            done.root.folder()
        );
    }
    Ok(())
}
