# trops

trops records the commands you run and the files you change, without you having to think about it. Later, you can look back at what was done, when, on which host, and for which task.

The original idea comes from [trops-legacy](https://github.com/kojiwell/trops-legacy), the first trops, written in Python. The project has moved from there to this repository: a from-scratch redesign in Rust for macOS and Linux, built together with AI.

> **Status:** early work. Recording and looking back works on one host. Working with AI works too. Records can be [shared between hosts](docs/book/src/sharing-records.md) through a Git repository, on a server or in a folder on NFS.

## What it does

- **Keep parallel work apart.** Each terminal session has its own ID and its own log.
- **Bring related work together.** Tag your work with an issue or task ID, then look it up across sessions.
- **Show what changed in a file.** Each change is recorded with a diff, the owner and the mode.
- **Mask secrets before writing.** Passwords and tokens are masked, and files such as private keys are left out. This cannot catch everything.

- **Keep output when you ask for it.** Command output is not recorded unless you want it.

Planned:

- **Put human and AI work in one log.** An AI can read what you did and continue from there, and you can see what the AI did.
- **Share between hosts.** Records are shared through a Git repository, on a server or in a folder on NFS.

## Install

You need macOS or Linux, with:

- Git 2.28 or later
- [Rust](https://www.rust-lang.org/tools/install) 1.95 or later, to build the program
- zsh, or bash 4.4 or later. The bash that comes with macOS is older; `brew install bash` installs a newer one.

If you use the older trops, first read [Moving from the older trops](#moving-from-the-older-trops).

1. Install the program from [crates.io](https://crates.io/crates/trops). Cargo builds it and puts it in `~/.cargo/bin/trops`.

   ```sh
   cargo install trops --version 1.0.0-alpha.8 --locked
   ```

   The version is needed because this is an alpha version: without it, Cargo looks only for finished versions.

   To get the newest state of the work instead, build it from the source:

   ```sh
   git clone https://github.com/kojiwell/trops.git
   cd trops
   cargo install --path . --locked
   ```

2. Create the directory for the records. It has the name of the host, such as `~/.local/share/trops/host1`, unless you set `TROPS_DIR`. If several hosts have the same home directory, for example on NFS, first read [what to do there](docs/book/src/sharing-records.md#hosts-with-the-same-home-directory).

   ```sh
   trops setup
   ```

3. Add one line to the end of `~/.zshrc`, or of `~/.bashrc` for bash. Then open a new terminal.

   ```sh
   eval "$(trops shell-init zsh)"
   ```

   ```sh
   eval "$(trops shell-init bash)"
   ```

If the shell cannot find `trops`, `~/.cargo/bin` is missing in your `PATH`.

## Updating

1. Run `cargo install` from step 1 of [Install](#install) again, with the newest version from [crates.io](https://crates.io/crates/trops). It replaces the program. If you have [copied it to another place](docs/book/src/sharing-records.md#what-to-watch-out-for), such as `/usr/local/bin`, copy it again.

2. Open new terminals. A shell that is already open keeps the functions of the old version, although `trops --version` shows the new one.

3. If you use the [plugin for Claude Code](integrations/claude-code/README.md), update it too. Both lines are needed: the first one gets the list of what is new, and the second one updates the plugin.

   ```sh
   claude plugin marketplace update trops
   claude plugin update trops@trops
   ```

   If you forget this, trops says so when it needs a newer plugin: at the start of a Claude Code session, and in `trops status`.

4. Start Claude Code again, from a new terminal, also if you do not use the plugin. Until then, it keeps the old plugin, and a copy of the shell functions from when it started.

## A first session

Type these lines one by one. They work in an empty directory of their own.

```sh
mkdir trops-try && cd trops-try
trops on
trops tag 'app#12'
echo 'color = red' > settings
sed -i.bak s/red/blue/ settings
trops log
trops diff settings
trops off
```

`trops log` shows a table of what you did, without small commands such as `ls`, unless they failed:

```text
TIME      ID  COMMAND                          FILES
10:02:03  3   echo 'color = red' > settings    /home/user1/trops-try/settings (created, user1:user1 0644)
10:02:10  5   sed -i.bak s/red/blue/ settings  /home/user1/trops-try/settings (modified, user1:user1 0644)
```

`trops diff settings` shows what the last change did to the file.

To see everything about one command, show the record with its ID:

```sh
trops show 5
```

## Everyday use

| Command | What it does |
|---|---|
| `trops on`, `trops off` | Start and stop recording in this shell. `ontrops` and `offtrops` do the same |
| `trops status` | Show whether trops is recording, and where to |
| `trops tag 'app#12'` | Tag the work from now on |
| `trops tag --id <id> --remove 'app#12'` | Take a wrong tag off an earlier record or session. Without `--id`, from the work from now on |
| `trops log` | Show the work with the current tag from all sessions as a table, also that of an AI. Without a tag, show this session |
| `trops log --this-session` | Show only this session, also when a tag is set |
| `trops log --tag 'app#12'` | Show the work with this tag from all sessions, and from all hosts that share their records |
| `trops log --since 2h` | Show the work of the last two hours from all sessions |
| `trops log --markdown` | Print the table for an issue or a document |
| `trops show <record>` | Show one record, with the diffs of its files |
| `trops files` | List the files that were changed while trops was on, or added. `trops files .` lists only those below the directory that you are in |
| `trops files --check` | List the recorded files that changed since then without trops, or are gone. Records nothing |
| `trops files --host <host>` | List the files that another host has recorded and shared. `trops diff <file> --host <host>` compares one of them with the file here |
| `trops log <file>` | Show the history of a file. With `--diff`, also what each change was |
| `trops diff <file>` | Show what the last change did to a file. `trops diff <file> <version>` compares with an older version from its history |
| `trops capture -- <command>` | Run a command and keep its output. `trops show <record> --output` shows it |
| `trops capture --last` | Keep the output of the last command afterwards. Works inside tmux |
| `trops note '<text>'` | Add a note to this session |
| `trops add <file>` | Record a file now, for example after a script changed it |
| `trops remove <file>` | Stop recording a file. Its history stays |
| `trops no-content add <directory>` | Record which files change below it, but not their content. For example for source code. `trops no-content list` shows the directories. Those for temporary files, such as `/tmp`, are [on it by default](docs/book/src/design/commands.md#temporary-files) |

`trops <command> --help` explains the options. Some things to know:

- trops finds changes in the files that are **named on the command line**. For files that a script changes, use `trops add` before and after it, without `sudo`.
- A file that you open **inside an editor** is not on the command line either. For Vim, [one line of setup](docs/book/src/editors.md) records these files too.
- A line that your shell keeps out of its history is not recorded. In many setups, this is a line that starts with a space.
- Secrets are masked by their form. A password that is typed as a plain argument is not recognized.
- Each shell records only after `trops on`. To record always, add `trops on` after the line in `~/.zshrc` or `~/.bashrc`.

The [Commands](docs/book/src/design/commands.md) chapter has the details, and [Log format](docs/book/src/design/log-format.md) lists the files whose content is left out.

## Recording an AI tool

trops can also record what an AI tool does: its commands and its file edits. See [Recording an AI tool](docs/book/src/ai-tools.md).

## Moving from the older trops

Both programs are called `trops`, so only one of them can be active in a shell. The new one never changes the records of the older one.

1. Run `offtrops` in every shell where the older trops is on.
2. In `~/.zshrc` or `~/.bashrc`, remove the lines of the older trops: `eval "$(trops init ...)"`, `ontrops <env>`, and those that set or create `TROPS_DIR`. The new trops needs a directory of its own, and refuses one that holds other files.
3. Uninstall the older program, for example with `pipx uninstall trops`. This does not touch its records.
4. Follow [Install](#install), and open a new terminal. `trops --version` must print 1.0 or later.

The older records are not taken over. They stay where they are: the log is `log/trops.log` in the older directory, and the files are in the Git repositories below `repo/`.

| Older trops | Now |
|---|---|
| `trops env create <name>` | `trops setup`, or `trops setup --workspace <name>` to keep some records apart |
| `ontrops <name>` | `trops on`, or `trops on <name>` for a workspace |
| `ttags <tag>` | `trops tag <tag>` |
| `trops log \| trops tldr` | `trops log` |
| `trops tldr --save` | `trops log --markdown > file.md` |

## Plan

1. Record and look back on one host
2. Output and notes
3. Working with AI
4. Sharing between hosts

The [Roadmap](https://github.com/kojiwell/trops/issues/1) lists each step in order.

## Build and test

```sh
cargo build                                  # the program is target/debug/trops
cargo test
cargo fmt --check
cargo clippy --all-targets -- -D warnings
```

The tests need `zsh`, `bash` 4.4 or later, and `tmux`.

A change of the plugin in `integrations/claude-code/` needs a new version of the plugin, because Claude Code does not give the change to anyone without it. A test checks this, and says what to do.

To try a build without touching your own records, give it a directory of its own:

```sh
export TROPS_DIR=/tmp/trops-try
target/debug/trops setup
eval "$(target/debug/trops shell-init zsh)"
```

## Documentation

- **Book:** the design, in [`docs/book`](docs/book/src/SUMMARY.md). With [mdBook](https://rust-lang.github.io/mdBook/) installed, run `mdbook serve docs/book --open`.
- **Slides:** the same decisions in short form. Open `docs/deck/index.html` in a browser.
- **Sample log:** [`docs/examples/k7m2q9x4.jsonl`](docs/examples/k7m2q9x4.jsonl), to try with `jq`.

## License

MIT. See [LICENSE](LICENSE).
