# Commands (Decided)

The program is called `trops` and replaces trops-legacy. The two cannot both be active in one shell.

## Names

Every command is a subcommand of `trops`, such as `trops on`, `trops off` and `trops tag`. `ontrops` and `offtrops` stay as short aliases, because they are typed every day. `ttags` is dropped.

The reason is that an English speaker should be able to guess what a command does. In `ttags`, it is not clear what the first `t` stands for.

For the same reason, these draft names were replaced:

| Draft | Name | Why the draft was unclear |
|---|---|---|
| `trops run`, `trops grab` | `trops capture -- <command>`, `trops capture --last` | Neither says that output is kept |
| `trops init zsh` | `trops shell-init zsh` | Sounds the same as `trops setup` |
| `trops record` | `trops record-command` | Sounds like starting to record, which is `trops on` |
| `--env` | `--workspace` | Suggests environment variables, or test and production |
| `--actor` | `--by human`, `--by ai` | A technical word; the log field is still called `actor` |
| `--new` | `--unread` | Does not say since when |

## The shell setup

A program cannot change the shell that started it. `trops shell-init` therefore prints a shell function called `trops`, which handles `trops on` and `trops off` and passes everything else to the program.

```sh
eval "$(trops shell-init zsh)"    # in ~/.zshrc
eval "$(trops shell-init bash)"   # in ~/.bashrc
```

- The session ID is in `TROPS_SESSION`, so programs started from the shell can find the session.
- A shell started from another shell does not record until `trops on` is run in it, and then it gets its own session.
- Bash 4.4 or later is needed. The `/bin/bash` of macOS is older.
- **Several lines pasted at once:** Bash runs them one after another without a prompt in between. Each command gets a record of its own, with its exit code, files and output. If Bash refuses a line because of a syntax error, the exit code of the command before it is lost. trops then says so, and records 2, the code of the error. zsh runs all of the lines as one command, so there is one record with all of them, and the exit code is that of the last one.
- A line that the shell keeps out of its history is not recorded either. This is the case for a line that starts with a space, if the shell is set up that way.
- Recording adds about 15 ms to a command, and about 25 ms if it names files. Another 130 ms are added when a file did change. This was measured on a laptop from 2022 with a local disk.
- If trops cannot record a command, it says so once, and the shell goes on as usual.
- If the older trops is active in the shell, the new one does not start, and says why.

### A shell from before an update (Decided)

A shell reads the setup once, at its start. After an update of trops, it goes on with the old one until it is closed. Newer features can then be missing in it, and `trops off` and `trops on` do not help. So `trops on` and `trops status` warn, and say to open a new terminal. Recording goes on as before.

- **How trops knows it:** the setup passes a part of the hash of its own content to the program in `TROPS_SHELL_SETUP`, and the program compares it with the one that it would print now. An update that does not change the setup gives no warning.
- **Setups from versions up to 1.0.0-alpha.12** do not say what they are, so they count as old. With one from 1.0.0-alpha.9 or older, only `trops status` warns, while trops is on.

### After a login with SSH

If trops is on in a shell, a login with a plain `ssh host2` turns trops on there, with the same tags. [Going on with a tag on another host](../ssh.md) describes the setup.

- **The user turns it on in SSH:** `SendEnv LC_TROPS` in the user's own `~/.ssh/config` is the only switch. trops has no setting for it, on neither host. Without this line, nothing is passed on, and `trops setup` and `trops status` say so. trops does not change the file itself, because every host that the user logs in to can then get the value. The name starts with `LC_`, because many SSH servers accept `LC_*` without a change.
- **The value** is the session ID, a colon, and the tags as a JSON array, such as `k7m2q9x4:["app#12"]`.
- **Why trops looks for the line itself:** many systems have `SendEnv LC_*` in `/etc/ssh/ssh_config`, so SSH alone would send the tags to every server, also for people who have set up nothing. `trops on` therefore reads `~/.ssh/config` and the files that it includes. Only a `SendEnv` with the name `LC_TROPS` counts, and not `LC_*`. If there is none, or the file cannot be read, the variable does not exist at all. trops does not look at `Host` and `Match`: [which hosts get the value](../ssh.md#only-for-some-hosts) is up to SSH.
- **In the local shell:** with this line, the setup exports `LC_TROPS` while trops is on, and removes it with `trops off`. It reads the tags again before each command, because `trops tag --id` can change them from elsewhere. For this, it reads the small file that holds them, and starts no program. A script that changes the tags and then runs `ssh` itself still passes on the earlier ones.
- **On the other host:** the setup turns trops on only in the shell of the login. That is an interactive shell whose terminal is the one in `SSH_TTY`, without `TROPS_SESSION`. Shells below it, tmux, `sudo`, the terminal of an editor, and `bash -ic '...'` inherit such variables too, but are not the login. The setup removes `LC_TROPS` in each interactive shell that does not record, so the value is used once.
- **The value comes from outside.** trops accepts only a session ID and valid tags, up to 4096 bytes. Control characters are refused, and so are the characters that change the direction of a text. The value is never run as a command, and the message about a bad value does not show it.
- **If it does not work,** for example because `trops setup` was not run there, one message says so, and the login goes on.
- **The session** on the other host is a new one, and the session that the login came from is [in its first record](log-format.md#one-log-line). Both keep their own ID, because the numbers of their records would collide otherwise.
- **To see that they belong together:** `trops show` and `trops status` have a line such as `SSH from:  k7m2q9x4 on host1`. Without a tag, `trops log` shows the work of all sessions that such logins connect, [with the other work that is connected](#the-work-that-is-connected-to-this-session). `trops log --ssh` does so also when a tag is set, or for `--session <ID>`. It finds the same ones from each of them, also over three hosts. The hosts have to [share their records](../sharing-records.md) for this. If the records of the other session are not here, trops says so.
- **An AI** must not look like a person on the other host. The hook of Claude Code removes `LC_TROPS` for the commands of the AI. trops cannot do this for a tool without such a hook, and the other host cannot tell the two apart.
- **There is no command** such as `trops ssh host2` for now. It can be added for servers that do not accept the variable.

## How file changes are found

trops looks at the files that a command line names, before the command starts and after it ends. If a file is different, it stores both versions and writes a `file` record.

- **Which files:** the words of the line, with quotes, variables, `~`, `{a,b}`, `*` and `>` read as the shell does. With `cp`, `mv` and similar commands, the files in the target directory are included. New files, deleted files, and changes to the owner or mode alone are recorded too.
- **Which files are not found:** those that the line does not name, such as new files that a script, `make` or `git pull` creates. If trops has recorded such a file before, [it finds the change](#recorded-files-that-a-line-does-not-name-decided). Files that are opened inside an editor are found if [the editor reports them](../editors.md). Directories are not searched, and folders such as `/etc` are not watched. Record such a file with `trops add <file>`.
- **Commands that only read**, such as `cat`, `less` and `tail`, are not checked. Otherwise a growing log would look as if `tail -f` had changed it.
- **Files that only root can read** are read with `sudo -n`, which never asks for a password, and only when the command itself was started with `sudo`. If that fails, the file is recorded without its content. This happens before the first `sudo` in a while, because no password has been given yet. It also happens if root cannot run trops, because the program is in a closed home directory [on NFS](../sharing-records.md#what-to-watch-out-for). The shell then says so once. The settings for what is left out are read by the user and passed on, so root does not need `TROPS_DIR`. If even the directory is closed, trops cannot tell that a file was there, so it says that the file was modified.
- **Binary files** are recorded [without their content](#binary-files), unless the settings allow it.
- **Size:** files over 1 MB are recorded without their content. The same goes for the files after the first 20 MB of one command.
- **After Ctrl-Z:** `fg` checks the files of the stopped command again.
- **In the background:** for a command that ends with `&`, only what it changed before the next prompt is recorded.
- **Others at the same time:** if someone else changes a named file while the command runs, trops cannot tell the two apart.

### Recorded files that a line does not name (Decided)

A script, `make` or `git pull` changes files that the line does not name. So trops also looks at the files that it has already recorded, before and after each command, and records a change as "modified during the command". It does not say "by", because someone else may have made the change.

```text
2026-12-24 10:05  k7m2q9x4-3  c2e94f0  modified during the command  ./deploy.sh
```

- **Which commands:** those of a person in zsh and bash, those of an AI through the hook, and those that `trops capture` records. Lines of one word count too, such as `make`. Commands that only read, such as `ls` and `grep`, are left out.
- **Only recorded files:** a new file that a script creates is not found. Record it once with `trops add <file>`.
- **How it compares:** by the size, the times and the inode. trops only reads a file if one of them is different.
- **A change from before the command** is not counted for it. If a file is already different from its last record, trops compares with what the file was at that moment, and the earlier change stays `(changed outside trops)`. For this, it keeps one copy of the file below `state/`, and does not read it again before each command.
- **No change is recorded twice:** if the newest record of the file has the state that the file has now, there is nothing to add. This is so for the edits of an AI that was started with the command, and for files that an editor reports. What [another command at the same time](#commands-at-the-same-time-decided) has found is an exception.
- **All recorded files, up to 1,000,** the ones that changed last first. `trops status` says so when there are more.
- **Files on a network disk are skipped** by default, because looking at many files can be slow there.
- **The same rules about content:** secret files, binary files, large files and the 20 MB of one command are treated as if the line named them. Files below a directory of `trops no-content` are not looked at. trops never uses `sudo` for this.
- **A problem stops nothing:** if the files cannot be compared, the command and the files that it names are recorded as usual, without a message.
- **In the log,** such a record has the field `"found":"during"`. Older versions ignore it, and show the change like any other one of the command.
- **Time:** at most 10 ms more for each command, with 1,000 files on a local disk. Once after an update, a deletion or a change of the settings, all logs and files are read again, which can take about a second, or several with thousands of logs.
- **A shell from before the update** does not ask trops before a line of one word. Changes of such lines are found after the shell was opened again.

To change this, edit `config.toml`:

```toml
[recorded_files]
check = true
on_network_disks = false
```

- **`check = false`** turns it off. Files that a line names are still recorded. `trops status` says that it is off.
- **`on_network_disks = true`** also looks at files on network disks.
- Versions up to 1.0.0-alpha.20 do not know these settings, and refuse a `config.toml` with them.

#### Commands at the same time (Decided)

If two commands run at the same time, nobody can tell which of them changed a file. The one that ends first records the change. If the other one has nothing to do with it, it gets the same change, so the one that made it is never left out. [The history of the file](#the-history-of-a-file) shows one change with both commands:

```text
10:02:41  k7m2q9x4-3  c2e94f0  modified during the command  sh deploy.sh
          r9t4c2vb-5           the same change              make test
```

A change is left out for a command if it was recorded

- **with the name of the file:** by a command that names it, by an edit, or with `trops add`.
- **by a session that was started from this command,** directly or further below. So the command that a person started an AI with does not get what the AI did, and also not what a script of the AI changed. This is also so if the AI goes on with an earlier session in another shell.
- **by a command that ran inside of this one,** in the same shell. An AI can run several commands at once, so those of one AI session count as unrelated.
- **before the command had started,** such as while an AI tool was waiting for a permission.

What is left after that, and recorded by nobody, belongs to the command as usual. If several commands changed the file one after the other, each step is a record of its own.

- **How it is stored:** the second command repeats the record of the first one, with the same time and the same versions. That is how the history knows that both are one change. There is no field for it, and older versions show two changes.
- **A command that names the file and ends last** records the change a second time, because it does not look for other records. The history then joins the two if their versions are the same, and if the duration of the command is known.
- **Not known:** if an AI runs in the background of a shell, its changes also count as started from there. A later command of that shell does not get them, even if it was the one that made a change.

#### Files that change all the time (Decided)

A log would get a record with almost every command. So after a file has changed during five commands in a row, trops stops looking at it around each command. It says so once after the fifth command, and `trops status` names the file.

- **In a row** means: five records of the file that were found in this way, without a record between them that names the file. The row also ends if a command in between finds the file as it was recorded last. So a script that is run often does not stop it, if other commands run in between. A log goes on growing between the commands, so short commands that do not see it grow do not end the row. Without the content, as for a file over 1 MB, trops cannot tell, and the row goes on.
- **Commands that only read,** such as `ls`, do not count. So five runs of the same script with only such commands in between are five in a row.
- **It starts again** when a command that names the file changes it, when an AI edits it, or with `trops add <file>`. This also works if the file has not changed: then there is a record `added` with the same version.
- **Nothing is stored for it.** trops counts in the logs of this workspace, so the result is the same after the list of files was made again.

## The full set

| Command | What it does |
|---|---|
| `trops on [workspace]` | Start recording in this shell (alias: `ontrops`); `--by ai --tool <name>` starts a session for an AI |
| `trops off` | Stop recording (alias: `offtrops`) |
| `trops tag '<tag>'` | Tag the work from now on; `--add '<tag>'` keeps the other tags, `--remove '<tag>'` and `--clear` take tags off, `--id <id>` is for an earlier record or session |
| `trops log` | Show the work with the current tag as a table, or without a tag, this session and what is connected to it |
| `trops log --all` | Show [the work of everyone](#the-work-of-everyone-decided) |
| `trops log -i` | [Choose a row](#choosing-a-row-on-the-whole-screen-decided) on the whole screen, and see its details |
| `trops log --unsent` | Show [what the next sync sends](#what-was-not-sent-yet-decided) |
| `trops log --requests` | List [the requests to an AI](#the-requests-to-an-ai-decided), and how much was done for each |
| `trops files` | List the files that were recorded; `trops files .` those below this directory, `--host <host>` those of another host |
| `trops files --check` | List the recorded files that are different now, or gone |
| `trops log <file>` | Show the history of one file |
| `trops show <record>` | Show the details and the diff of one record; `--output` adds the captured output |
| `trops show <file>` | Show what is in the version that was recorded last; `trops show <file> <version>` shows another one from its history, `--host <host>` one of another host |
| `trops diff <file>` | Show what the last change did to a file; `trops diff <file> <version>` compares with a version from its history, `--host <host>` with that of another host |
| `trops capture -- <command>` | Run a command and keep its output |
| `trops capture --last` | Keep the output of the last command |
| `trops note '<text>'` | Add a note; `--by ai` when an AI writes it |
| `trops add <file>` | Record a file now |
| `trops remove <ID>` | [Delete a record](#deleting-records): a command with its kept output, an output, a note, or the words of a request; `--dry-run` and `--yes` as below |
| `trops remove <path>` | [Delete the records](#deleting-records) of a file, or of all files below a directory, and stop recording them; `--dry-run` only shows what would be deleted, `--yes` does not ask, and `--keep-records` only stops recording |
| `trops no-content add <directory>` | Record changes below a directory without the content; also `remove` and `list` |
| `trops setup` | Set up this host; `--workspace <name>`, `--remote <url>` and `--branch <name>` are optional, and `--yes` allows the first send. `--sync manual` or `--sync automatic` decides [when records are exchanged](sharing.md#when-the-sync-runs) |
| `trops shell-init zsh` | Print the shell setup, for zsh or bash |
| `trops sync` | Exchange records with the other hosts. It asks before [the first send](sharing.md#before-the-first-send-decided); `--yes` allows it, and `--dry-run` only shows what would be sent |
| `trops status` | Show the workspace, session, tags and sync state, and the AI sessions of this host |
| `trops record-file <file>` | Used by hooks and editors: call it with `--before` before an edit, and without it afterwards |
| `trops record-command` | Used by hooks: `--by ai --tool <name> --exit <code> -- '<command>'` |

Options for `trops log`: `--tag`, `--session`, `--this-session`, `--ssh`, `--host`, `--by`, `--since`, `--until`, `--limit`, `--all` (`-a`), `--small`, `--markdown`, `--json`, `--unread`, `--unsent`, `--requests` and `--interactive` (`-i`). `trops show` also takes `--json`.

## Keeping the output of a command

`trops capture -- <command>` runs the command and keeps what it prints. The screen, the colours, the exit code and the keyboard work as without trops. `trops show <record> --output` shows the result.

- **One record:** the shell records the line as always, and an `output` record refers to it. If a line has several captures, each of them has its own output. Changed files are found as well: `trops capture -- sudo vim /etc/hosts`.
- **Without a hook:** where no hook records the command, `trops capture` writes the same records itself, with the exit code, the time, the changed files and the output. This is the case over SSH, such as `ssh host1 'TROPS_SESSION=k7m2q9x4 trops capture -- uptime'`, in a scheduled job, and in a new window of tmux before `trops on`. The record shows the command as trops got it, so a pipe or a `cd` around it is missing, and each `trops capture` has a record of its own.
- **How trops knows:** `TROPS_SESSION` does not tell, because every program below a shell has it. So the shell setup notes the process of its shell when it runs. What is below that process, or in the same terminal, belongs to a line that the shell records. This includes scripts and `sh -c`. The hooks of AI tools are found as [described below](#recording-the-commands-of-an-ai).
- **If the record cannot be written,** trops prints a warning, and the exit code is still that of the command.
- **What is kept:** the text as it is read on the screen. Colours and other instructions for the terminal are removed, and only the last state of a progress bar stays. Then secrets are masked.
- **Limit:** 1 MB. A longer output loses its middle, and a line in the text says how many bytes are missing. To change the limit, set `max_bytes` below `[output]` in `config.toml`.
- **What can be run:** a program with its arguments. Aliases and shell functions do not work, because trops is not a shell. For several commands, use `trops capture -- sh -c '...'`.
- **`sudo`** asks for its password again inside `trops capture`, because the command gets a terminal of its own. The password is not in the output, because it is not shown.
- **Ctrl-Z** does not stop a command inside `trops capture`.
- It needs a session. If trops is not on, it says so and does not run the command.

### Afterwards

`trops capture --last` keeps the output of the last command, when `trops capture` was forgotten. It works only inside tmux. Elsewhere, trops shows how to run the command again with `trops capture`.

- trops looks for the line with the last command in the window, and takes what is between it and the next prompt. It then shows the beginning and the end, and asks before anything is kept.
- Commands that start with `trops` are skipped, so it still works after a look at `trops log`.
- If the line is not found, trops says so and keeps nothing. This happens when it has scrolled out of the memory of tmux, when the window was cleared, and when the command ends with a masked secret, because the end of the secret is not known.
- Masking and the limit are the same as above.

## Sessions of an AI

A hook of an AI tool starts a session for it, and sets `TROPS_SESSION` to the ID that is printed:

```sh
trops on --by ai --tool some-agent --tool-session 1234 --print-session
```

- `--tool-session` is the ID that the tool itself uses. The same ID always leads to the same trops session, so every hook can ask again. Without it, a new session is started each time.
- If `TROPS_SESSION` was set before, that session becomes the parent. The AI gets the workspace of the parent, and the tags that are set there at that moment. From then on, `trops tag` in one of the two does not affect the other.
- Without a parent, the session has no tags, and uses the records without a workspace unless one is given.
- All commands that write a record use the actor of the session, so `trops note`, `trops add` and `trops tag --id` need no option for it. `--by ai` is refused in the session of a person.
- **Claude Code** sets `TROPS_SESSION` with a hook when it starts. If the plugin was enabled later, this hook has not run. `trops` then finds the session through `CLAUDE_CODE_SESSION_ID`, which Claude Code sets for its commands. This only happens if `TROPS_SESSION` is missing or belongs to a person, and only for a session that a hook has already started. Other tools have to set `TROPS_SESSION`.
- **A person in a shell that comes from an AI,** for example in tmux that the AI has started, has the same variables. `trops on` therefore notes in `TROPS_NOT_FROM` that a person works there.
- `trops status` in the shell of an AI says which tool it is.

### The version of the plugin

The plugin for Claude Code and the program are updated separately. The plugin has a version of its own, which only changes when the plugin does. trops knows the oldest plugin that fits, and the plugin knows the oldest trops that fits.

- **How they are compared:** the hook of the plugin sets `TROPS_PLUGIN_VERSION` and `TROPS_PLUGIN_NEEDS` for `trops hook`, which compares them. They are variables and not options, because an earlier trops would refuse an option that it does not know, and record nothing.
- **A plugin without a version** is from before this, and counts as old. trops knows that it is a plugin from `CLAUDE_PLUGIN_ROOT`, which Claude Code sets for its hooks. Someone who calls `trops hook` from hooks of their own, without the plugin, gets no warning.
- **When it is said:** once, when a session starts or is resumed, and not again after `/compact` or `/clear`. The message names the commands for the update. Recording goes on.
- **A trops that is too old:** versions up to 1.0.0-alpha.7 do not compare anything, so the script of the plugin looks at `trops --version` at the start of a session. Their `trops status` cannot warn.
- **In `trops status`:** trops keeps what the plugin said at the last start of a session in `state/plugin.json`, and compares it again each time. After an update of the plugin, the warning goes away with the next start of Claude Code. It also goes away 7 days after the last start, for people who do not use the plugin any more.

## Recording the commands of an AI

`trops record-command` records a command that has already run. A hook of an AI tool calls it after each command:

```sh
trops record-command --by ai --tool some-agent --exit 0 -- 'make test'
```

| Option | Meaning |
|---|---|
| `--exit <code>` | the exit code; always needed |
| `--ms <number>` | how long it ran, in milliseconds |
| `--cwd <directory>` | where it ran, if not in the current directory |
| `--tool-session <id>` | the ID that the tool itself uses, as for `trops on` |

- **Which session:** the one in `TROPS_SESSION` if it belongs to this tool. If it belongs to a person, the AI gets one session of its own below it. With `--tool-session`, that ID decides.
- **Secrets:** the command is masked like any other. Without a command, `record-command` reads it from the input. This is better for hooks, because the arguments of a program can be seen by other users of the host.
- **Captured output:** after a call with `--before`, `trops capture` leaves the record to the hook, and the output is attached to it. Without that call, trops cannot know about the hook, so `trops capture` writes the record itself. `record-command` then adds no second one if the line is nothing but this `trops capture`. A longer line, such as `cd app && trops capture -- make`, gets a record next to it. So use `--before` if you can. If `--ms` is missing, trops takes the newest output for each `trops capture` in the line. An output from inside a script is then not attached.
- **Changed files** are found if the hook also calls the command with `--before` just before it runs, in the same directory and with the same command line: `trops record-command --before --by ai --tool some-agent -- 'make test'`. Without this call, only the command is recorded.

### Edits without a command

Many AI tools change files directly. Their hook calls `trops record-file` twice for each edit:

```sh
trops record-file --before --by ai --tool some-agent /etc/hosts
trops record-file --by ai --tool some-agent /etc/hosts
```

- The diff shows only this edit, because it compares the file before and after it. New and deleted files are recorded as well.
- Several edits and commands can go on at the same time.
- If there was no call with `--before`, trops compares the file with the version that was last recorded, like `trops add`.
- The record belongs to no command, so it has no `of` field. Instead, it has [the directory](log-format.md#one-log-line) in which the hook was called, and `trops show` shows it.

### Files that an editor saves

An editor makes the same two calls without `--by` and `--tool`, around each time it saves a file. If a command that is still running names the file, these calls do nothing, because the file is then recorded with that command. [Recording files inside an editor](../editors.md) describes the setup.

## Notes

`trops note '<text>'` adds a remark to the session, for example why something was done. It has the tags that are set at that moment. Secrets are masked, and trops says so.

In `trops log`, a note has a row of its own that starts with `(note)`. `trops show` shows it in full.

## Recording a file now

`trops add` is for changes that trops cannot find by itself, for example new files that a script creates. A file that was added once is then [looked at around each command](#recorded-files-that-a-line-does-not-name-decided).

- It compares the file with the version that was last recorded in the same workspace, and records the change. The diff can therefore show changes that others made in between.
- A file that has not changed is not recorded again. A file that is gone is recorded as deleted.
- Several files can be given. The record belongs to no command, so it has no `of` field. Instead, it has [the directory](log-format.md#one-log-line) that you are in.
- It needs a session, so trops has to be on.
- For a secret file, trops says that only the owner and mode were recorded.

Run it without `sudo`, also for files of root. `sudo` removes the variable with the session of the shell, so trops cannot tell where to record, and says so. Everything that you can read is recorded with its content, such as `/etc/hosts`. For a file that only root can read, only the owner and the mode are recorded. To record its content, edit it with a command such as `sudo vim <file>` while trops is on. This does not work if trops is installed in a closed home directory [on NFS](../sharing-records.md#what-to-watch-out-for).

## Deleting records

`trops remove` is for what was recorded by mistake, such as a command with a password, a file with private content, or the temporary files of an AI. [Deleting records for good](../deleting-records.md) says what is gone afterwards, and what is not.

### Single records (Decided)

```sh
trops remove --dry-run k7m2q9x4-12   # only show what would be deleted
trops remove k7m2q9x4-12             # show it, and delete it after a question
```

```text
To delete: 1 command and 1 output
  k7m2q9x4-12 (command, 2026-12-24 10:12:03)
    trops capture -- some-tool login plum
  k7m2q9x4-13 (output of k7m2q9x4-12, 14 bytes)
    Welcome, plum
1 other record has the same text, and stays: k7m2q9x4-9
Delete these records? They cannot be brought back. [y/N]
```

- **What can be deleted:** a command together with its kept output, an output alone, a note, and the words of a request. Several IDs, also together with files, are deleted in one step.
- **A request** keeps its mark, because it says which records belong to it. Without its words, it looks like one that was recorded [without them](#the-text-of-a-request).
- **What cannot be deleted:** the start of a session, a change of tags, and a single change of a file. trops says what to do instead. If one of the IDs cannot be deleted, nothing is.
- **Only records of this host and user.** For others, trops says on which host they were recorded.
- **The records of files that the command changed stay.** trops names the files. `trops log` then shows these changes without a command.
- **Other records with the same text stay,** and are named: the same command line, or the line `trops note '...'` of a note.
- **A whole ID means the record.** For a file with such a name, write `./k7m2q9x4-12`. A number alone, which `trops show` takes, is not enough.
- **What is in the records** is shown in a terminal only. In a pipe, a file or the output of an AI tool, the text is left out, because the secret would get there too.
- **`trops log` does not show** that something was deleted. The numbers of the other records stay the same.

### Files

```sh
trops remove --dry-run notes.txt   # only show what would be deleted
trops remove notes.txt             # delete its records, and do not record it any more
trops remove ~/scratch             # the same for all files below a directory
trops remove --keep-records notes.txt   # only stop recording it
```

- **What is deleted:** every record of the file, and its recorded content. The file itself is not touched.
- **It asks first,** because the records cannot be brought back. The question shows how many records and files it is about. `--yes` answers it in advance. Without a terminal and without `--yes`, nothing is deleted.
- **From then on,** no change of the file is recorded, whoever makes it: a command, an editor or an AI. If a command changes it, trops only remembers the ID of the command and the path, on this host, so that [`trops show`](#looking-at-one-record-or-one-file) can say so. This is never sent.
- **A directory** counts with everything below it, also what does not exist any more. Files that are created there later are not recorded either. Another name of the same directory, through a link, counts as well.
- **The commands stay.** trops says how many of them contain the name of a deleted file or directory. Kept output and notes stay, too.
- **It counts for this host and user,** in every workspace. Records of other hosts and users are not touched.
- **To record it again:** `trops add <file>` records the file as it is now, and its changes from then on. This also works for one file below a directory that was removed. `trops add <directory>` takes the directory off the list, and records nothing by itself.
- **`--keep-records`** only stops recording. `trops log <file>` still shows the earlier records, and `trops files --all` marks the file with `not recorded any more`.

### For both

- **What was not sent yet** is gone completely, also from the Git history on this host. Content that another record still needs stays, for example if another file had the same.
- **What was already sent** is deleted from the newest state of the shared repository with the next sync, so no host shows it after its own next sync. It stays in the Git history of the shared repository, and in the copies of other hosts. trops says so. If there was a password in it, change the password. See [Deleted records](sharing.md#deleted-records-decided).
- **It does not need `trops on`,** and a session that is on goes on recording.
- **It can be stopped at any point.** The next `trops remove` or `trops sync` finishes it, and `trops status` shows a warning until then.
- **An AI uses it only when the user asks for it.** [The skill](human-and-ai.md#how-the-skill-reads-the-records-decided) says so.

Versions up to 1.0.0-alpha.8 only know single files on the list. They still record files below a directory that was removed.

## Recording changes without the content

trops keeps the content of every file that changes. For source code in a repository of its own, this keeps each change twice, and sends the code to everyone who can read the shared records. For such directories, it is enough to know what changed:

```sh
trops no-content add ~/workspace      # record changes below it without the content
trops no-content remove ~/workspace   # record them with the content again
trops no-content list                 # show the directories
```

- **What is recorded:** the path, the kind of change, the time, the tags, who did it, the owner and the mode. `trops log` shows `(modified, no content, user1:user1 0644)`.
- **What is not recorded:** the content, and so no difference. `trops show` and `trops diff` say why. This is the same for commands, editors and AI tools.
- **How a change is found:** while a command runs, trops remembers a hash of the content. It is deleted after the command, and is not in the records.
- **The user names the directories,** apart from those for [temporary files](#temporary-files). trops does not look for `.git` by itself, because `/etc` or a home directory can be in Git too, and their changes should be kept.
- **Links:** a file counts if its path, or the place that it leads to, is below a directory on the list.
- **`trops add <file>`** records the content of this one version, because the user asks for it. Later changes have no content again. A file on the list of secret files stays without content.
- **What was recorded earlier stays,** also in the shared repository. The next change of such a file has no content, neither from before nor from after it.
- **The path, the command line and captured output are still recorded.** Content that is typed on a command line, such as `echo 'color = red' > settings`, stays in it.
- The list counts for this host and user, in every workspace. It does not need `trops on`.

### Temporary files

Temporary files fill the records, above all when an AI works, and their content is rarely needed later. So these directories are on the list from the start:

| Directory | What it is |
|---|---|
| `/tmp` | Temporary files. On macOS this is also `/private/tmp`, because links are followed |
| `/var/tmp` | Temporary files that stay after a restart |
| `/var/folders` | The temporary files of each user on macOS |
| `/dev/shm` | Temporary files in memory on Linux |

- **The changes themselves are recorded,** so it can still be found out what was done.
- **To record the content there too,** for example to look into something in detail, take the directory off the list: `trops no-content remove /tmp`. This stays so after an update of trops. `trops no-content add /tmp` puts it back. Content from before cannot be brought back.
- **A directory below one of them,** such as `/tmp/work`, cannot be taken off alone. trops says so.
- **`trops no-content list`** marks them with `(by default)`, and leaves out those that this host does not have.
- **`$TMPDIR` is not used,** because it can be different in each shell. Then the same file would be treated in different ways.
- Versions up to 1.0.0-alpha.8 record the content there, unless the user has added the directory.

### Binary files

Nobody can read the differences of packages, databases, compressed dumps and programs. They make the repository large, and a dump can hold private data. So binary files are recorded without their content, wherever they are. `trops log` shows `(modified, binary, user1:user1 0644)`.

- **Which files are binary:** the content tells, not the name. A binary file has a zero byte. Text in UTF-16 has zero bytes too, so a file is text if it starts with the mark of UTF-16 (BOM) and can be read as such. Other encodings, such as Shift JIS, are text.
- **`.sql` dumps are text,** and are recorded with their content. trops cannot tell a dump from a script. To leave them out, use `trops no-content add` for their directory, or put `"*.sql"` in `add` below `[secret_files]`.
- **`trops add <file>`** records the content of this one version. Later changes have no content again.
- **When a text becomes binary,** or the other way round, the text is still recorded with its content.
- **What was recorded earlier stays,** also in the shared repository. `trops remove` deletes it.

This is a rule of its own, apart from the list of `trops no-content`: that list is about places, and this rule is about what is in a file. To change it, edit `config.toml`:

```toml
[binary_files]
without_content = true
allow = ["*.mo", "/srv/some-tool/small.db"]
```

- **`allow`** names binary files to record with their content. The patterns are [those of the secret files](log-format.md#changing-the-list).
- **`without_content = false`** records the content of all binary files.
- **The other rules come first:** `allow` does not bring back the content of a secret file, of a file below a directory without content, or of one over 1 MB.
- Versions up to 1.0.0-alpha.11 record the content of binary files. They do not know these settings, and refuse a `config.toml` with them.

## Tags

- `trops tag 'app#12'` replaces the tags that were set before. Several can be given: `trops tag 'app#12' 'app#13'`.
- `trops tag --add 'app#13'` keeps the tags that are set, and adds one. `--add` can be given several times. A tag that is set already is not added twice.
- `trops tag` alone shows the tags that are set.
- `trops tag --remove 'app#12'` takes one of them off, and `--clear` all. `--remove` can be given several times, and together with `--add`: `trops tag --add 'app#13' --remove 'app#12'`. If one part is wrong, nothing is changed.
- When an AI sets or clears its tags, trops names the session, so that it is clear that the shell of the person was not tagged: `New records of session p3w8d5nh (some-agent) get: app#13`.
- The tags belong to the session, so other sessions keep their own.
- A tag has no spaces and no commas.
- With `--id`, nothing is replaced: `trops tag --id <id> 'app#12'` is the same as with `--add`. Tags are only taken off with [`--remove` and `--clear`](#take-a-tag-off-earlier-work).
- With `--id`, a new `tag` record is written to the current session, or to the tagged one if trops is not on. trops says what was tagged: `Tagged session p3w8d5nh (some-agent, 9 records) with app#12.`
- A session of this host that is tagged with `--id` can still be in use. The tag is therefore also added to those that are set there, so that `trops status` and `trops log --unread` in that session know it. This is how a person gives a tag to a running AI.
- The `tag` record covers what the session has done up to then. What it does next has the tags that are set, so `trops tag 'app#13'` or `--clear` in that session ends the tag there.
- For a session of another host, the tag is for all of its records, also later ones, because what is set there cannot be changed from here.

### Tag several records at once

```sh
trops tag --id 'k7m2q9x4-[3-8]' --id p3w8d5nh-12 'app#12'
```

- **`--id` can be given several times,** and takes a range in brackets. `'k7m2q9x4-[3,5-8]'` and `'k7m2q9x4-3,p3w8d5nh-[1-5]'` work too. The quotes are needed, because shells use brackets for file names.
- **If one part is wrong, nothing is changed.**
- **In a range,** each command, note and request gets the tag, and each file that was recorded without a command. Changed files and kept output belong to their command, and are found with it. Small commands such as `ls` get the tag too.
- **Both ends have to be there.** Numbers in between can be missing, for example after `trops remove`.
- **What has the tag already** is not tagged again. trops says how many these were: `Tagged 4 records with app#12. 2 others had it already.`
- **With `--remove` and `--clear`,** a range loses the tags where it has them. If none of its records has the tag, trops says so and changes nothing. A record that is named alone has to have the tag.
- **One `tag` record is written for each record,** so older versions can read it too.

### Tags and the issues of a Git server (Decided)

The tags that are set are also in the message of the commit with a changed file:

```text
Record /etc/hosts

Tags: owner/app#12
```

If the shared repository is on a server with issues, such as GitHub, the server can link this commit to the issue after a sync. The changed files then show up in the history of the issue by themselves.

- **Which issue it is:** `#12` is an issue of the **shared repository with the records**, and not of the one with the code. `owner/app#12` is an issue of another repository on the same server. A short form such as `app#12` is good enough for trops, but GitHub does not link it.
- **Who sees it:** the path of the file, the tags and the link to the commit can be visible to those who can read the issue. The content of the file is only for those who can read the shared repository.
- **One command is one entry,** also if it changed several files. The message then says `Record 2 files`. The version from before the command is a commit of its own, and has no tags, because it can be the work of someone else.
- **The first sync may not show up.** On GitHub, the commits of the push that created the branch were not in the history of the issues. Those of later pushes were.
- **Every commit is an entry.** After a sync with 60 commits for one issue, GitHub showed all 60.
- **Only changed files count.** Commits that send the logs or keep an output have no tags.
- **Later changes of the tags** do not change commits that were made before.
- **No issue is closed by this.** Servers close an issue if a word such as `fix` or `closes` stands in front of it. Tags that can be an issue therefore come first, so `fix` and `#12` become `Tags: #12, fix`. A tag that is such an instruction itself, such as `fix:#12` or `fixes#12`, is left out of the message. So are names with an `@` in front, which would notify that person, `#done` behind a key such as `PROJ-1`, and what is longer than 1000 bytes in total. The records always have all tags.
- **The name of a file** is not in the message if it has such an instruction in it, or a line break. The message is then `Record a file`.
- **To turn it off,** add this to `config.toml`. It counts for later commits. Versions up to 1.0.0-alpha.9 do not know this setting, and refuse the file:

  ```toml
  [tags]
  in_commits = false
  ```

### Take a tag off earlier work

A tag that was given by mistake can be removed from an earlier record or session:

```sh
trops tag --id k7m2q9x4-2 --remove 'app#12'   # from one record
trops tag --id k7m2q9x4 --remove 'app#12'     # from a session, and all of its records
trops tag --id k7m2q9x4 --clear               # all tags
trops tag --id 'k7m2q9x4-[3-8]' --remove 'app#12'   # from several records
trops tag --id k7m2q9x4 --add 'app#13' --remove 'app#12'   # another tag instead
```

- Nothing that was written is changed. A new `tag` record says which tags are taken off, and trops says what it did: `Removed app#12 from session k7m2q9x4 (human, 9 records).`
- It does not matter whether the tag was set when the work was done, or was given later. It can also be given again.
- If the session is of this host, the tag is also taken off those that are set there. For a session of another host, this is not possible: if the tag is still set there, later work gets it.
- If the work does not have the tag, trops says so and records nothing.
- **A tag for a whole session:** version 1.0.0-alpha.1 and other hosts give a tag to all records of a session, also later ones. `trops tag` says so if that is the case in this session, and `--id <session> --remove` ends it.
- All hosts need a version of trops that knows this. An older one ignores it, and still shows the tag.

## What `trops log` shows

By default it is a tidy table that leaves out small commands such as `ls`. `--small` shows them too, and `--all` shows [the work of everyone](#the-work-of-everyone-decided).

```text
TIME      ID  EXIT  COMMAND              FILES
10:02:03  2         sudo vim /etc/hosts  /etc/hosts (modified, root:root 0644)
10:03:10  4   1     some-tool status
```

- **Columns:** time, ID, exit code, command and changed files. The exit code is shown only when it is not 0. The tags are shown only when they differ between the rows. The host is shown when it differs, or when a row comes from another host. Who did the work, `human` or the name of the AI tool, is shown when both are in the table, or several AI tools. If the rows are from different users, the user is named instead: `user1` for a person, and `some-agent (root)` for an AI.
- **ID:** what `trops show` needs. In the session of this shell, it is only the number. When other sessions are shown, it is the whole ID.
- **Small commands:** `ls`, `ll`, `la`, `cd`, `pwd`, `clear`, `history`, `which`, `man` and trops itself, except for `trops capture`. A line with several commands is small if all of them are. A small command that changed a file or failed is shown. `--small` shows all of them, and does not change which work is shown.
- **Files:** each one with its change, owner, group and mode. If the owner or mode changed, both values are shown, such as `0644 -> 0600`. If more than 10 files changed [without being named](#recorded-files-that-a-line-does-not-name-decided), as with `git switch`, the table shows 5 of them and says how many more there are. `trops show`, `--json` and `--markdown` have all.
- **Time:** local time. The date is added if not everything is from today.
- **Width:** the table fits the terminal. If there is no room for the files next to the commands, they are shown below them. Long commands lose their end, and long paths lose their start. Nothing is cut when the output goes to a file or another program.
- **Which work:** if tags are set, all work with any of them, as described [below](#the-work-with-the-current-tag). Otherwise the session of this shell, and [all work that is connected to it](#the-work-that-is-connected-to-this-session). If trops is not on, it starts from the session that started last.

### The work with the current tag

Whoever has set a tag usually wants to see the work on that task, also what an AI, another terminal or another host did. So in a session with tags, `trops log` alone shows that work from all sessions, without typing the tag again:

```text
This is the work with app#12 from all sessions.
2 rows of this session without app#12 are not shown. Use --this-session to see this session.
```

- **The messages** are on the error output. The second one is for work from before the tag was set, which would otherwise be missed without a word.
- **The newest 50 rows** are shown, because a task can go on for weeks. trops says how many earlier ones there are. `--limit` changes the number, and `--tag 'app#12'` shows all.
- **`--this-session`** shows only this session. It can be used together with the options below.
- **With `--all`, `--session`, `--tag`, `--host`, `--by`, `--since`, `--until` or a file,** the tags that are set make no difference.
- **`--json` and `--markdown`** choose the same rows.

### The work that is connected to this session

Someone turns trops on, starts an AI from that shell, and moves between hosts with SSH. This is one piece of work, so without a tag, `trops log` shows all of it, in the order of time:

```text
TIME      ID          HOST   BY          COMMAND
10:02:03  k7m2q9x4-2  host1  human       some-tool status
10:03:10  p3w8d5nh-2  host2  human       sudo systemctl restart some-tool
10:04:25  70fkuj9s-2  host1  some-agent  make test
This is the work of this session and of the ones connected to it. Use --this-session to see only this session.
```

- **Connected** are the sessions that [a login with SSH](#after-a-login-with-ssh) links, in both directions and over several hosts, and the sessions of the AI tools that were started from any of these. The result is the same in each of them, also in the session of an AI.
- **Not connected** is the work in another terminal, so parallel work does not get mixed up. The same goes for an AI that was not started from a shell where trops is on. A tag brings these together, and `--all` shows them too.
- **The newest 50 rows** are shown, because an AI can run many commands. trops says how many earlier ones there are, and `--limit` changes the number.
- **`--ssh`** shows the same work also when a tag is set, and for another session with `--session <id>`. It shows all rows. It can be used together with the options below, such as `trops log --ssh --by ai`.
- **`--this-session`** shows only this session, and `--session <id>` only that one.
- **Other hosts:** their work is here after a sync. If the records of the session that a login came from are not here, `trops log --ssh` says so, and so does the line `SSH from` in `trops status` and `trops show`.
- **The messages** are on the error output, and `--json` and `--markdown` choose the same rows.

The sessions keep an ID of their own on each host. With one ID for all, two hosts would give the same numbers to their records, and two logins to one host would write to the same log.

### The work of everyone (Decided)

`trops log --all`, or `-a`, shows the work of all sessions, of people and AI tools, on all hosts that share their records. Small commands are in it too. The tags of this shell do not narrow it.

- **The newest 50 rows** are shown, as without the option. `--limit` changes the number.
- **Together with an option that chooses the work,** such as `--session`, `--this-session`, `--ssh`, `--tag`, `--host`, `--by`, `--since` or `--until`, it shows all of that work, with small commands and without a limit.
- **`--requests --all`** lists the requests of all sessions.
- **`--unread --all`** is about the same work as `--unread`, with small commands.

Versions up to 1.0.0-alpha.17 only add the small commands with `--all`, and do not know `--small`.

### Finding work in other sessions

`--tag`, `--host`, `--by`, `--since` and `--until` look at all sessions of all hosts, unless `--session`, `--this-session` or `--ssh` says which ones. If several options are given, all of them must match.

`--since` and `--until` together show a limited time. This is the work of two days:

```sh
trops log --all --since 2026-12-24 --until 2026-12-25
```

| Option | Shows |
|---|---|
| `--tag 'app#12'` | work with this tag, including tags that were added afterwards |
| `--session <id>`, `--this-session` | one session, or that of this shell |
| `--host host1` | work on one host |
| `--by human`, `--by ai` | the work of people, or that of AI tools |
| `--since <time>` | work since then: `30m`, `2h`, `3d`, `1w`, `10:00` (today), `2026-12-24` or `'2026-12-24 10:00'` |
| `--until <time>` | work before then, in the same forms. A day alone is meant with all of its work |
| `--limit 20` | the newest 20 rows; a command and its files are one row |

### The requests to an AI (Decided)

One session of an AI can hold many requests over several days. A mark in its log says where each one begins, so that the work for one request can be found and explained:

```console
$ trops log --requests
TIME      ID   COMMANDS       FILES  REQUEST
10:02:11  120  12 (1 failed)  3      (request) Fix the port
10:20:45  141  0              0      (request) Yes, go on
10:21:30  142  4              1      (request)
```

- **What belongs to a request:** all records from its mark up to the next one, by their number. Work in the background that goes on during the next request counts for that one.
- **The ID of the mark stands for the request.** `trops show 120` also says which record is its last one. `/trops:explain` of the plugin takes this ID.
- **Which requests:** the same choice as for the rows, also with `--all`, `--session`, `--tag`, `--host`, `--since`, `--until` and `--limit`. A request has the tags of its mark and of what was done for it. `--json` adds the last record (`through`), the counts, and for a short look the first commands and files and the last note.
- **The label `(request)`** is the same in every language, like `(note)`. If nothing follows it, the words were not kept.
- **In the usual list,** a mark with its words is a row between the commands, so that one can see why they were run. It is like a note there, also with `--json`, `--markdown` and `-i`, and `--limit` counts it. As the person wrote it, `--by human` shows it and `--by ai` does not:

  ```console
  $ trops log
  TIME      ID   BY           EXIT  COMMAND
  10:02:11  120  human              (request) Fix the port
  10:02:40  121  claude-code        grep -rn port app.conf
  10:03:05  122  claude-code  1     make test
  ```

- **Without its words,** a mark would only be an empty row there. Then it is only in the list of `--requests`, and trops does not count it as something that is not shown.
- **Not work:** a mark never counts as unread, and `--unread` does not show it. It is not in the history of a file either.
- **Every request gets a mark,** also a short one such as "yes, go on". trops does not decide what belongs together. The skill `/trops:requests` does that when it shows the list.
- **Not a request:** what comes from a subagent, a command in the background or another session. Claude Code sends these in the same way, and trops knows them by how they begin.
- **A known limit:** a task that was started by a schedule gets a mark too, as if the person had typed it. Claude Code sends both in exactly the same way, so trops cannot tell them apart.
- **Never in the way:** if the mark cannot be written, the request goes on, and nothing is said. The next command has the same problem and says so.

The marks come from the plugin for Claude Code, since version 0.3.0. A new session for each request was rejected: tags and what is unread belong to a session, and short answers would make many tiny ones.

#### The text of a request

The first line of a request can be kept with its mark. This is a setting in `config.toml`, for all later requests on this host:

```toml
[requests]
first_line = true
```

- **A new setup writes `true`,** and says so, with the way to turn it off. The list is only really useful with the words, and commands are recorded by default too.
- **Without the setting, it is off,** and only the mark is recorded. This is so for everyone who set trops up before it existed. They may share their records already, and have not agreed to share the words of their requests. What was sent is hard to take back.
- **Nothing turns it on later:** no update of trops or the plugin, and not another `trops setup`. It does not change a value that is there either. The skill `/trops:requests` says how to turn it on, but does not do it by itself.

What is kept:

- **The words as they were written,** also with slips of typing or dictation. `trops log --requests` shows them like this.
- **Masked** like a command. This cannot catch every secret.
- **At most 200 characters,** because a request that was dictated is often one very long line. The secrets are masked before it is cut. A `…` at the end says that something is missing.
- **Pasted text is left out,** if Claude Code marks it as pasted. A short text can look as if it was typed, and then its first line is kept. If the request has nothing else, no text is kept.
- **If a request begins with a tag** such as `<name>`, no text is kept, because an editor can add a file or a selection in this way.
- Versions up to 1.0.0-alpha.16 do not know this setting, and refuse a `config.toml` with it.

#### Summaries are made when they are read

The words of a request are often not what one wants to read later. So `/trops:requests` shows its point in one short line, from the words and from what was done. trops itself writes no summary, and neither it nor the hook calls an AI:

- **A wrong summary could not be repaired** without the original words. They stay in the record, and the skill shows them when asked.
- **What was done is only known afterwards.** "Yes, go on" says nothing before that.
- **There is no cost for each request,** and nothing to wait for.

The skill says that the lines are summaries by the AI, and marks what is a guess. It saves nothing. Keeping the summaries is left for later.

### Work of an AI without a tag

If an AI works on the task without its tag, `--tag` does not find that work. trops says so on the error output, for `--tag` and for `trops log` in a session with tags:

```text
12 rows without a tag, of an AI session that was started from a shell with app#12, are not shown. To tag that session: trops tag --id p3w8d5nh 'app#12'
```

- **Which sessions:** only those that were started directly from a session that has work with this tag, so that unrelated work is not mentioned. Small commands of that session, such as `trops tag` itself, are not enough. If an AI started another one, its session counts in the same way as a shell.
- **Which rows:** those without any tag. Work with another tag is not mentioned, because that tag was chosen for it.
- **The other options count too.** What `--by`, `--host`, `--since`, `--until`, `--session`, a file or `--limit` leaves out is not mentioned, nor are small commands without `--small` or `--all`.
- **Several sessions** are one message. It names the three with the newest work.
- **If such a session also has work with another tag,** the advice is to tag single records. `trops log --session <id>` shows their numbers.
- **To tag work of another host,** trops must be on. The message says so if it is not.
- Rows that are counted as rows of this session are not counted again. `trops log --unread` does not have this message.

### Choosing a row on the whole screen (Decided)

`trops log -i`, or `trops log --interactive`, opens the same rows as a list. There is no need to type an ID to see the details:

```text
  TIME      ID  EXIT  COMMAND AND FILES
  10:02:03  2         sudo vim /etc/hosts  /etc/hosts
> 10:03:10  4   1     some-tool status
  10:04:12  5         systemctl restart some-tool

↑↓ choose   Enter details   / search   r reload   q quit                  2 of 3
```

| Key | In the list | In the details |
|---|---|---|
| Up, Down, `k`, `j` | choose a row | scroll |
| Page Up, Page Down | go one page | scroll one page, also with Space |
| Home, End, `g`, `G` | go to the first or last row | go to the start or end |
| Enter | show the details | |
| `/` | search; Enter keeps the result, and Esc ends the search | |
| `r` | read the records again | |
| `q` | end | go back to the list |
| Esc | end the search | go back to the list |
| Ctrl-C, Ctrl-Z | end at once, or stop until `fg` | the same |

- **The list** starts at the newest row. Which rows it has, and in which order, is the same as without `-i`, and the other options work too, such as `trops log -i --tag 'app#12' --by ai`. What `trops log` says below the table comes after the end.
- **The details** are what `trops show --output` shows, so an output that was kept is there too. They are only read when a row is opened.
- **With a file,** such as `trops log -i /etc/hosts`, the list is [the history of this file](#the-history-of-a-file).
- **The search** looks at everything in the row, also at what does not fit on the screen, and at the tags, the host and who did the work. Small and capital letters are the same.
- **`r` shows what was recorded since then,** such as the work of an AI in another terminal. It uses the same options as at the start, and says what is new, such as `3 new rows`. The chosen row and the search stay. If the newest row was chosen, it is the newest one again, so `r` alone is enough to follow the work. Nothing is fetched from other hosts for it, and the list never changes by itself.
- **It only shows records.** Tags cannot be changed here, and nothing can be deleted.
- **With `--unread`,** the list starts at the oldest row. All rows count as read when it is closed with `q`, but not after Ctrl-C. `r` is not there, because it would not be clear which rows count as read.
- **It needs a terminal** for the keyboard and the screen. Without one, or if `TERM` is `dumb`, there is an error. `--json` and `--markdown` cannot be used with it.
- **The terminal is as before afterwards,** also after an error or a signal. What was on the screen comes back.
- **Nothing in a record can control the terminal.** Control characters are shown, such as `^[`. Those that change the direction of a text are replaced.
- **No library:** trops does this with what it already uses. A library would not take care of the signals either.

### Using the result elsewhere

- `--markdown` prints a table for an issue or a document. Times have a date and the offset from UTC. Commands are shown as code, so they cannot change the page or mention a person.
- `--json` prints one record on each line, in the format of [the log](log-format.md#one-log-line). A command is followed by the files that it changed and the output that was kept. There are two differences: `tags` includes the tags that were added afterwards, and every record has the `host` and `workspace` of its session.
- Both leave out small commands, unless `--small` or `--all` is given. What was left out is said on the error output, so it does not get mixed up with the result.

### Only what is new

`trops log --unread` shows what the session of the current shell has not read yet. It is made for AI tools, but it works for a person too.

- It looks at the tags of the session, or at the one in `--tag`. It leaves out the work of the session itself.
- What is shown counts as read. It then comes again only if output or a file is added to it.
- The oldest rows come first. With `--limit`, the rest comes the next time.
- `--session`, `--host`, `--by`, `--since` and `--until` cannot be used with it, because what they leave out would count as read.

### The files that were recorded

`trops files` lists each file of the workspace once, the one that changed last at the end.

```text
LAST CHANGE  CHANGES  FILE
12-23 09:12  1        /etc/some-tool/key (secret)
12-24 11:30  2        /etc/hosts
12 files are not shown (9 no content, 3 deleted). Use --all to see them.
```

- These are the files that changed while trops was on, or were added with `trops add`. trops does not watch them, so later changes from outside are not counted. To find those: [`trops files --check`](#recorded-files-that-changed-outside-trops-decided).
- Deleted files, and those without recorded content, are marked.
- **Left out by default** are files with `no content`, `deleted` ones, and those with `not recorded any more`. They are often temporary files, and there are many of them. `-a` or `--all` shows them. trops says on the error output how many there were, and why. A deleted file without content counts as `no content`.
- **Files with another mark are shown,** such as `secret`, `unreadable`, `too large` or `binary`. They were there after their last change, and only their content could not be kept.
- **A file that is named itself** is always shown, as in `trops files /tmp/some-tool.conf`.
- `trops files .` shows only the files below the directory that you are in, and `trops files /etc` those below `/etc`.
- `--session`, `--tag`, `--by` and `--since` choose changes, and only those are counted. `--json` prints one file on each line, and leaves out the same files.

### Recorded files that changed outside trops (Decided)

A recorded file can later be changed by a scheduled job, by a script, or by someone who does not use trops. `trops files --check` compares each recorded file with its last recorded version, and lists those that are different now.

```text
LAST RECORD  DIFFERENCE                       FILE
12-23 09:12  deleted                          /etc/some-tool.conf
12-24 10:02  changed (content, 0644 -> 0600)  /etc/hosts
12-24 11:30  unreadable                       /etc/sudoers
```

| Difference | Meaning |
|---|---|
| `changed` | The content, the owner, the group or the mode is different. The brackets say which. |
| `deleted` | The file is gone. This includes a link that leads nowhere. |
| `created` | The file was recorded as deleted, and is there again. |
| `replaced` | Something else is there, such as a directory. |
| `unreadable` | This user may not read the file, or an error stopped it, so trops cannot tell whether it changed. |

- **It only looks when it is asked,** and it only shows. Nothing is recorded, so the next check shows the same. `trops diff <file>` shows the new content together with the last recorded change, and `trops add <file>` records the file as it is now.
- **Which files:** those that `trops files --all` lists for this host, user and workspace. A path, `--tag`, `--session`, `--by` and `--since` choose files, and each one is compared with its newest version, also if that one has another tag. Files that were taken out with `trops remove` are not checked. `--host` cannot be used with it, because the files of another host are not here.
- **Files without recorded content,** such as secret or large ones, are compared by owner, group and mode. trops says on the error output how many there were. A change of only their content is not found. The same goes for a file that is on the list of secret files now, because trops does not open it.
- **Files that only root can read:** `sudo` is not used, because it is only for commands that were started with it. If their content was recorded, they are `unreadable`. If not, their owner, group and mode are compared.
- **Links are followed,** as when a file is recorded.
- **Messages** are on the error output, also when nothing is different.
- `--json` prints one of these files on each line: `path`, `time` of the last record, `difference`, and the recorded and current state as `before` and `after`. `content` is `same`, `different` or `not-compared`, and `skipped` or `error` says why something is missing.

The exit code is for scripts:

| Code | Meaning |
|---|---|
| 0 | Nothing is different, as far as trops could compare. Also if the options choose no file. |
| 1 | Something is different. |
| 2 | An error. Also if a file is `unreadable`, even if others are different, because the answer is not complete. The list is still printed. Also if nothing was recorded at or below the given path, or if it was all taken out with `trops remove`. |

### The history of a file

`trops log <file>` shows every recorded change of a file, from all sessions of the workspace, and what [others on this host](#changes-by-others-on-this-host-decided) did in between.

```text
TIME      ID          VERSION  CHANGE    COMMAND
                      5626abf            (before the first record)
10:02:03  k7m2q9x4-2  f719efd  modified  sudo vim /etc/hosts
                      81c0f3e            (changed outside trops)
11:30:12  r9t4c2vb-5  2bdf67a  modified  sed -i s/a/b/ /etc/hosts
```

- **Version:** the start of the content ID. It is long enough to be different for each version of the file. The same content always has the same ID, which is also its Git blob ID. There is none for a deleted file, and for a file that was recorded without its content. The change then says why.
- **Outside trops:** if the file was not the same before a change as after the one before, someone changed it while trops was off, or in a way that trops cannot see. These rows have no time, because it is not known.
- `--diff` adds the difference of each change.
- `-i` opens the history [on the whole screen](#choosing-a-row-on-the-whole-screen-decided), with the same lines. Enter on a change shows its command, with the difference of this file only. Other files that the command changed are named, and `trops show <ID>` shows everything. Enter on a line such as `(changed outside trops)` shows what changed there, and between which two records. `--diff` cannot be used with it.
- `--session`, `--tag`, `--by`, `--since`, `--until` and `--limit` choose changes. `--json` prints the file records, and with `--diff` also their differences.
- **The same change:** if [several commands ran at the same time](#commands-at-the-same-time-decided), the others are below the first one, without a time. It is still one change, also in the count of `trops files`. `--json` prints it once, and `also` has the IDs of the other commands.
- `BY` is shown if an AI changed the file, or different users did. An edit that it made without a command is shown as `(file)`.

#### Changes by others on this host (Decided)

Two users on one host, such as `user1` and `root`, [each have their own records](../sharing-records.md#several-users-on-one-host), and so has each workspace. Once a sync has brought the records of the others, the history of a file has their changes too:

```text
TIME      ID          VERSION  CHANGE    BY                 COMMAND
                      5626abf                               (before the first record)
10:02:41  k7m2q9x4-3  f719efd  modified  user1              sed -i.bak s/1/2/ app.conf
10:03:28  r9t4c2vb-3  81c0f3e  modified  root               sed -i.bak s/2/3/ app.conf
10:05:14  p3w8d5nh-3  2bdf67a  modified  some-agent (root)  sed -i.bak s/3/4/ app.conf
```

- **Only what fits exactly:** a change of someone else takes the place of `(changed outside trops)` if the file was the same before and after it as in the records around it, with the same owner and mode, and if the time fits. Several changes in a row can do this together. Otherwise the line stays, because nobody knows what happened.
- **At the same time:** if someone else has found [the same change during a command](#commands-at-the-same-time-decided), it is shown as the same change, and not as one more.
- **Before the first own change and after the last one,** the changes of others are shown if they lead to it, or go on from it. A file without its content is left out there, because the owner and the mode say too little.
- **Another machine with the same name** can also have such records. Its changes are usually left out, because they do not fit. If both machines have the same version of a file, a change from there can still be shown before the first own change or after the last one.
- **A file that only others have recorded** has no history here. `trops log <file> --host <host>` with the name of this host shows it.
- **`trops diff <file> <version>`** and `-i` take these versions too. `trops diff <file>` without a version, `trops files` and `trops files --check` are only about the own records. Nothing is recorded differently.
- **With `--host`,** each workspace has a table of its own, with only its own records.

### The files of another host

If hosts [share their records](../sharing-records.md), one of them can be set up like another one:

```sh
trops files --host host2 /etc          # which files were changed there
trops log /etc/hosts --host host2      # the history of one of them
trops diff /etc/hosts --host host2     # from the version of host2 to the file on this host
trops show /etc/hosts --host host2     # what is in the version of host2
```

- **It is what was recorded,** and not the file as it is on that host now. `trops diff` says when the version was recorded. A file that was never recorded is not listed. To get one, run `trops add <file>` there.
- **A path** stands for the same full path on that host, also `.`, and also if there is no such directory here.
- **Without content,** as for a secret file, there is no difference, and trops says why.
- **Workspaces:** if that host uses them, `trops files` and `trops log` show the records of each one below its name, such as `Records of host2+lab`. With `trops log -i`, the name is in a column of the list. `trops diff` and `trops show` take the version that was recorded last, and name the others.
- **An older version:** `trops show <file> <version> --host <host>` shows it, from any workspace of that host.
- **New records** are fetched first, as with `trops log`. If this is not possible, the ones that are already here are shown.
- `trops files --json` adds `host` and `workspace`.
- An unknown name is an error, which lists the hosts that are known.

## What was not sent yet (Decided)

`trops log --unsent` shows the records that the next `trops sync` sends, so that a person can look at them and delete some first. See [Look at the records before they are sent](../deleting-records.md#look-at-the-records-before-they-are-sent).

```text
TIME      ID  EXIT  COMMAND                     FILES
10:02:11  2         cd app
10:02:40  3         trops capture -- make test
10:03:05  5         echo 1 > a.txt              /home/user1/app/a.txt (created, +1)
6 records wait to be sent. Not in this list: the start of 1 session.
The kept output of these is sent too: k7m2q9x4-3. To read it: trops show <ID> --output
trops sync sends this.
```

- **It is what the shared branch does not have,** as far as this host knows from the last fetch. A record that was committed but not pushed is in the list, also after a sync that failed. After a change of the branch, all records of this host are. After a change to another repository, those of other hosts that are here are in it too, because they are sent along.
- **From all sessions and workspaces of this host,** with small commands, and without the usual limit.
- **The number is the same** as in `trops status` and `trops sync --dry-run`. It counts every record: a changed file and a kept output are records too, which are shown with their command. Starts of sessions, later changes of tags, and requests without their words have no row, so a line below the table names them.
- **A command that was sent before** is shown again if its output was kept later, because that output is new.
- **Deleted records** are not in it. If only a deletion is left to send, it says so.
- **It starts no sync,** unlike `trops log`. Otherwise the records could be sent while someone looks at them. With an automatic sync, the next command can still start one.
- **Together with** `--tag`, `--session`, `--by`, `--since`, `--until` or `--limit`, it shows a part, and says so. `--json`, `--markdown` and `-i` work as usual. `--host`, `--ssh`, `--unread`, `--requests` and a file are refused.
- **Without a shared repository,** it is an error that says so.

## What `trops status` shows

```text
Recording: on
Session:   k7m2q9x4, since 2026-12-24 10:00
Records:   6
Tags:      app#12
Workspace: none
Host:      host1
Directory: /home/user1/.local/share/trops/host1
Shared:    git@host9:records.git
Branch:    main
Sync:      automatic, last 2026-12-24 10:00, 4 records to send
SSH:       a login turns trops on there, with the same tags
```

- `Tags` are those that new records get. `Old tags` is added if earlier records of the session have others.
- `SSH` says whether [a login with SSH](#after-a-login-with-ssh) turns trops on on the other host. If not, it says what to do: add the line to `~/.ssh/config`, or turn trops off and on again if the line was added later. It only knows about this side, and not whether the other host has trops. It is left out for an AI, because nothing is passed on for it.
- `SSH from` is added after [a login with SSH](#after-a-login-with-ssh) that turned trops on. It is the session on the other host.
- `Sync` says first whether the sync is `automatic` or `manual`. `trops setup --sync` changes this. `trops log --unsent` lists the records to send.
- `Sync` says `a deletion to send` if only [deleted records](#deleting-records) are left to send.
- `Files` is added if [some recorded files are not looked at](#recorded-files-that-a-line-does-not-name-decided) around each command, with the reason.
- `Sending` is added until [the first send](sharing.md#before-the-first-send-decided) to this repository and branch was allowed.
- `Failed` is added if the last sync did not work, with the reason. A password in the address is masked.
- Without a shared repository, `Shared` says so, and `Branch` and `Sync` are left out.
- A warning is added on the error output if the directory was set up on another host. See [Hosts with the same home directory](../sharing-records.md#hosts-with-the-same-home-directory).
- Another warning is added if [the shell was opened before an update](#a-shell-from-before-an-update-decided) of trops.
- Another warning is added if the plugin for Claude Code and trops [do not fit together](#the-version-of-the-plugin).

Below it are the AI sessions of this host that a person may want to tag:

```text
AI sessions on this host in the last 12 hours:
  ID        TOOL        STARTED           LAST RECORD       TAGS  DIRECTORY
  p3w8d5nh  some-agent  2026-12-24 10:06  2026-12-24 10:07  none  /home/user1/app
To tag one: trops tag --id <ID> '<tag>'
```

- trops does not know when an AI has ended. It lists those with a record in the last 12 hours, at most 5, the newest work first.
- The directory is the one of the last command. The session of the shell itself is not repeated here.

If trops is not on in this shell, the first line says so. This is also the case in a shell that was started from one that records, because it does not record by itself.

## Looking at one record or one file

`trops show <record>` shows every field of a record. For a command, it also shows the diff of each file that the command changed.

- In the session of the current shell, the number is enough: `trops show 12`. If trops is not on, a number is about the session that started last, as in `trops log`.
- `--output` adds the output that was kept with `trops capture`.
- If the command changed a file that was taken out with `trops remove`, a line below the fields says so: `notes.txt changed, but is not recorded any more (trops add)`. Without it, this would look like a change that trops has missed. The line only appears on the host where the command ran, and as long as the file is not recorded. Commands from versions up to 1.0.0-alpha.11 do not have it, and `--json` does not contain it.
- With `--json`, the result is the same as from `trops log --json`, and each file record also has a `diff`. With `--output`, each output record also has its `text`.

### What is in a version of a file

`trops show` also takes a file, and prints what is in one of its versions. The versions are the short content IDs that `trops log <file>` shows.

```sh
trops show /etc/hosts 2bdf67a              # this version
trops show /etc/hosts                      # the version that was recorded last
trops show /etc/hosts 2bdf67a > hosts.old  # as a file
```

- **Without a version,** it is the last one in `trops log <file>`, and not the file as it is now. If the file was deleted, it is the last one before that. A message on the error output says which version it is.
- **Only the content is on the standard output,** byte for byte. On a terminal, control characters are made visible, as in the differences.
- **Without content,** as for a secret file, trops says why.
- **A number or a whole ID,** such as `12` or `k7m2q9x4-2`, is a record. For a file with such a name, write `./12`, or add the version.
- `--output` and `--json` are only for records.
- `--host` shows a version [from another host](#the-files-of-another-host).

### Comparing versions of a file

`trops diff` compares two versions of a file. The versions are the short content IDs that `trops log <file>` shows.

```sh
trops diff /etc/hosts                    # the version before the last recorded change, and now
trops diff /etc/hosts 5626abf            # this version, and now
trops diff /etc/hosts 5626abf 2bdf67a    # two versions
```

- After an edit, `trops diff <file>` therefore shows what the edit changed.
- If the file was changed again without trops, this is included, and trops says so. To see only that part, give the last recorded version.
- If the last change created the file, everything in it is new. After the first `trops add`, no earlier version is known, so the file is compared with the one that was added.
- It shows changes to the owner, group and mode as well.
- Any part of an ID is enough from its start, if it fits only one version of this file.

Both show the diff in the form of `diff -u`. In a terminal, it has colours unless `NO_COLOR` is set, and control characters in a file are made visible, such as `^[`.

## Not in the first version

The web view (`trops view --web` in trops-legacy) comes later.
