# trops

trops keeps one log of what you and your AI agents do in the shell: the commands, and the files that change. Any of you can look back at the work, and go on from there.

> **Status:** early work. Recording and looking back works on one host. Working with AI works too. Records can be [shared between hosts](docs/book/src/sharing-records.md) through a Git repository, on a server or in a folder on NFS.

## What trops is for, and what it is not for

**trops is for sharing what you know with people and AI agents that you trust:** to hand over work, to explain what was done and why, to work together, and to look back. It is just as much for you alone, to find out later what you did and why.

**It is more than a shell history.** A shell history helps you find a command again. trops keeps a whole piece of work together: what you and your AI agents ran, what changed in the files, and your notes, under one tag.

**Your records stay on your host until you share them.** trops sends nothing before you allow it. [Once you have](docs/book/src/sharing-records.md#before-the-first-send), new records are sent by themselves, unless you choose to send them by hand. When an AI agent reads your records, what it reads goes to the model that you use, and so usually to its provider.

**It is not for audits, or for watching people and AI agents.** The records are only as honest as those who make them. Anyone can turn trops off, leave something out, or change and delete their own records. That is on purpose: you decide what you record and what you share.

So do not use the records as proof of what someone did or did not do. If you need that, use a tool that is made for audits.

## What it does

- **Put your work and that of your AI in one log.** An AI can read what you did and continue from there, and you can see [what the AI did](docs/book/src/ai-tools.md).
- **Keep parallel work apart.** Each terminal session has its own ID and its own log.
- **Bring related work together.** Tag your work with an issue or task ID, then look it up across sessions.
- **Show what changed in a file.** Each change is recorded with a diff, the owner and the mode.
- **Mask secrets before writing.** Passwords and tokens are masked, and files such as private keys are left out. This cannot catch everything.
- **Keep output when you ask for it.** Command output is not recorded unless you want it.
- **Look up the work on all your hosts in one place.** Records can be [shared](docs/book/src/sharing-records.md) through a Git repository, on a server or in a folder on NFS.

## Install

You need macOS or Linux, with:

- Git 2.28 or later
- [Rust](https://www.rust-lang.org/tools/install) 1.95 or later, to build the program
- zsh, or bash 4.4 or later. The bash that comes with macOS is older; `brew install bash` installs a newer one.

1. Install the program from [crates.io](https://crates.io/crates/trops). Cargo builds it and puts it in `~/.cargo/bin/trops`.

   ```sh
   cargo install trops --version 1.0.0-alpha.21 --locked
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

   If you use a [plugin for Claude Code or Antigravity](docs/book/src/ai-tools.md), a new setup also keeps **the first line of each request** that you send to the AI, so that you can find it again. It is masked like a command, but this cannot catch everything, and others can read it if you share your records. To turn it off, set `first_line = false` in the `config.toml` of that directory. A setup from before this stays as it was: there, it is off.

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

   If you use the [plugin for Antigravity](integrations/antigravity/README.md), update it with:

   ```sh
   agy plugin install https://github.com/kojiwell/trops/tree/main/integrations/antigravity
   ```

   If you forget this, trops says so when it needs a newer plugin: at the start of a session, and in `trops status`.

4. Start Claude Code or Antigravity again, from a new terminal, also if you do not use the plugin. Until then, it keeps the old plugin, and a copy of the shell functions from when it started.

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
| `trops tag 'app#12'` | Tag the work from now on. This replaces the tags that are set. `trops tag --add 'app#13'` keeps them |
| `trops tag --id <id> 'app#12'` | Tag an earlier record or session. [Several at once](docs/book/src/design/commands.md#tag-several-records-at-once): `trops tag --id 'k7m2q9x4-[3-8]' 'app#12'` |
| `trops tag --id <id> --remove 'app#12'` | Take a wrong tag off an earlier record or session. Without `--id`, from the work from now on |
| `trops log` | Show the work with the current tag from all sessions as a table, also that of an AI. Without a tag, show this session and [all work that is connected to it](docs/book/src/design/commands.md#the-work-that-is-connected-to-this-session): of the AI tools that you started here, and on the hosts that you logged in to with SSH |
| `trops log -i` | Choose a row with the arrow keys, and press Enter to see its details. `/` searches, `r` reads the records again, and `q` goes back or ends |
| `trops log --this-session` | Show only this session |
| `trops log -a` | Show the work of all sessions, of people and AI tools, on all hosts that share their records. Small commands such as `ls` are in it too. `trops log --small` adds only these |
| `trops log --tag 'app#12'` | Show the work with this tag from all sessions, and from all hosts that share their records |
| `trops log --since 2h` | Show the work of the last two hours from all sessions. With `--until`, only what came before a time |
| `trops log --unsent` | Show what the next `trops sync` sends. With `trops setup --sync manual`, nothing is sent before you run it, so you can [look first](docs/book/src/deleting-records.md#look-at-the-records-before-they-are-sent) |
| `trops log --requests` | List [your requests to an AI](docs/book/src/ai-tools.md#find-an-earlier-request), and how much was done for each. If their words are kept, `trops log` shows them between the commands too |
| `trops log --markdown` | Print the table for an issue or a document |
| `trops show <record>` | Show one record, with the diffs of its files |
| `trops show <file>` | Show what is in the version that was recorded last. `trops show <file> <version>` shows an older one from its history. With `--host <host>`, it is one that another host has recorded and shared |
| `trops files` | List the files that were changed while trops was on, or added. `trops files .` lists only those below the directory that you are in. Deleted files and those without content, such as those in `/tmp`, are left out: `-a` shows them too |
| `trops files --check` | List the recorded files that changed since then without trops, or are gone. Records nothing |
| `trops files --host <host>` | List the files that another host has recorded and shared. `trops diff <file> --host <host>` compares one of them with the file here |
| `trops log <file>` | Show the history of a file. With `--diff`, also what each change was. `-i` lets you choose one |
| `trops diff <file>` | Show what the last change did to a file. `trops diff <file> <version>` compares with an older version from its history |
| `trops capture -- <command>` | Run a command and keep its output. `trops show <record> --output` shows it |
| `trops capture --last` | Keep the output of the last command afterwards. Works inside tmux |
| `trops note '<text>'` | Add a note to this session |
| `trops add <file>` | Record a file now, for example after a script created it |
| `trops remove <ID>` | Delete a command with its kept output, a note, or the words of a request. It asks first. [What is gone afterwards](docs/book/src/deleting-records.md) depends on whether it was sent |
| `trops remove <path>` | Delete the records of a file, or of all files below a directory, and stop recording them. It asks first; `--dry-run` only shows what would be deleted, and `--keep-records` keeps the earlier records |
| `trops no-content add <directory>` | Record which files change below it, but not their content. For example for source code. `trops no-content list` shows the directories. Those for temporary files, such as `/tmp`, are [on it by default](docs/book/src/design/commands.md#temporary-files) |

`trops <command> --help` explains the options. Some things to know:

- trops finds changes in the files that are **named on the command line**. Files that it has recorded before are also found when a script changes them. They are shown as "modified during the command", because someone else may have changed them at that moment. For a new file that a script creates, use `trops add`, without `sudo`.
- A file that you open **inside an editor** is not on the command line either. For Vim, [one line of setup](docs/book/src/editors.md) records these files too.
- A line that your shell keeps out of its history is not recorded. In many setups, this is a line that starts with a space.
- Secrets are masked by their form. A password that is typed as a plain argument is not recognized.
- After a login with SSH, trops can turn itself on with the same tags. This needs [one line in `~/.ssh/config`](docs/book/src/ssh.md).
- Each shell records only after `trops on`. To record always, add `trops on` after the line in `~/.zshrc` or `~/.bashrc`.

The [Commands](docs/book/src/design/commands.md) chapter has the details, and [Log format](docs/book/src/design/log-format.md) lists the files whose content is left out.

## Recording an AI tool

trops can also record what an AI tool does: its commands and its file edits. See [Recording an AI tool](docs/book/src/ai-tools.md).

## Plan

The [Roadmap](https://github.com/kojiwell/trops/issues/1) says what is done and what comes next.

## Build and test

```sh
cargo build                                  # the program is target/debug/trops
cargo test
cargo fmt --check
cargo clippy --all-targets -- -D warnings
```

The tests need `zsh`, `bash` 4.4 or later, and `tmux`.

A change of the plugin in `integrations/claude-code/` or `integrations/antigravity/` needs a new version of that plugin, so that installed clients get the change. A test checks this, and says what to do.

To try a build without touching your own records, give it a directory of its own:

```sh
export TROPS_DIR=/tmp/trops-try
target/debug/trops setup
eval "$(target/debug/trops shell-init zsh)"
```

## Documentation

- **Website:** <https://kojiwell.github.io/trops/>, with the book. The front page is `docs/site/index.html`, written by hand. Its font, JetBrains Mono, has [its own license](docs/site/fonts/LICENSE). The book uses the same file. Each change on `main` is published after the checks pass.
- **Book:** the design, also [on the website](https://kojiwell.github.io/trops/book/). Its source is in [`docs/book`](docs/book/src/SUMMARY.md). With [mdBook](https://rust-lang.github.io/mdBook/) installed, run `mdbook serve docs/book --open`.
- **Slides:** the same decisions in short form. Open `docs/deck/index.html` in a browser.
- **Sample log:** [`docs/examples/k7m2q9x4.jsonl`](docs/examples/k7m2q9x4.jsonl), to try with `jq`.

## Name

trops comes from "tracking operations" and rhymes with "drops."

## License

MIT. See [LICENSE](LICENSE).
