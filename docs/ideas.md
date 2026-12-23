# re-trops: Ideas

Last updated: 2026-12-23

re-trops is a from-scratch redesign of [trops](https://github.com/kojiwell/trops), built together with AI. The goal is to match or exceed what trops does.

This document records the current ideas. No code has been written yet. Each section is marked with its status:

- **Decided**: agreed. Change it only on purpose.
- **Proposal**: a concrete idea on the table, not agreed yet.
- **Open**: still under discussion.

## Status at a glance

| Topic | Status |
|---|---|
| Purpose | Decided |
| A separate ID for each session | Decided |
| Tags that link work across sessions and hosts | Decided |
| Human and AI work in the same log | Decided |
| Capturing command output: on request, or afterwards | Decided |
| Limits for captured output: size, masking, and what is captured afterwards | Decided |
| Recording AI work: hooks for commands and file changes, the skill for short notes | Decided |
| Session ID, tag, actor and output for AI work | Decided |
| How the skill reads the records: through trops commands | Decided |
| Secrets in command lines and recorded files | Decided |
| Format of one log line, and the file layout below each root | Decided |
| How trops remembers what an AI session has read | Decided |
| List of files left out by default | Decided |
| Every command is a `trops` subcommand, with `ontrops` and `offtrops` as aliases | Decided |
| Clearer names for six draft commands and options | Decided |
| The program is called `trops` and replaces the current one | Decided |
| The full set of commands and options | Decided |
| `trops log` shows a tidy table by default | Decided |
| No web view in the first version | Decided |
| Runs on both macOS and Linux | Decided |
| Repository is private for now | Decided |
| All documentation in this repository is in English | Decided |
| Implementation language: Rust | Decided |
| Sharing between hosts: one branch, one folder per host | Decided |
| Optional workspace to split records on one host | Decided |
| Rules that keep the sharing layout safe | Decided |

## Purpose (Decided)

Record the commands I run and the diffs of the files I change, without having to think about it.

- Log when a file was edited, which file it was, and its owner and mode.
- Show the log as a table when I want to look at it.

## Key properties (Decided)

### Each session has its own ID

Each session has its own trops ID. When several terminals are open, for example in tmux, and each is used for a different job, their records stay separate.

### Tags link related work

A tag can refer to a GitHub issue or a Backlog.md task ID. Work done in different sessions, or on different hosts, can then be looked up together by the same tag.

## What was unsatisfying in trops

Even after setting it up, the information was hard to bring together in one place. This may be because trops tries to cover a lot of ground.

## Human and AI work in the same log

**Goal (Decided):** trops is the shared base where both human work and AI work are collected.

Example:

1. The AI cannot find some information, or its investigation is heading in the wrong direction.
2. I run the real command-line tools myself, and record their output in trops as well.
3. I tell the AI about it.
4. The AI uses a Claude skill to access the trops records in its own way, and continues the work.

### Capturing command output (Decided)

A shell hook sees a command and its exit code, but not its output. Output is captured in two ways:

- **On request (the usual way):** I ask for the output to be recorded when I run the command.
- **Afterwards (when I forgot to ask):** I capture the output of the last command, after it has run. Long output may be cut off.

Recording all output automatically was **rejected**. There is too much of it, and passwords and other secrets could be left in the records.

These limits apply:

- **Size:** up to 1 MB for each capture. Longer output keeps its beginning and end, and the record says how many bytes were left out. The screen always shows everything. The limit can be changed in the settings.
- **Secrets:** passwords, tokens, private keys and similar values are masked by default, before anything is written. A mark shows where something was masked. Masking cannot find every secret, so do not capture the output of a command that is known to print one.
- **Capturing afterwards:** takes only the output of the last command, and shows it for confirmation before saving. At first only tmux is supported. Elsewhere, trops says so and suggests running the command again with capture on.

The commands are `trops capture -- <command>` and `trops capture --last`.

### Recording AI work (Decided)

- **Commands and file changes:** recorded automatically by hooks in the AI tool. Nothing depends on the AI remembering to do it, but each AI tool needs its own hook.
- **Short notes on findings:** written by the AI itself, through the skill. Only notes are recorded this way.

AI work follows these rules:

- **Session ID:** the AI has its own session ID, even when it is started from my terminal. The record also says which human session started it.
- **Tag:** the AI inherits the tag that is set when it starts. Changing the tag in my terminal later does not affect the running AI; its tag has to be changed explicitly.
- **Actor:** every record says who did the work, a human or an AI, and which AI tool it was. The hook fills this in for the records it makes, not the AI. Tags are not used for this, so they stay free for linking to tasks.
- **Output:** the output of AI commands is not kept by default. The AI captures it only when it is worth keeping, on request, in the same way as I do. The command and its exit code are always recorded. A command captured this way must not be recorded twice.

The commands are `trops record-command --by ai --tool <name> --exit 0 -- '<command>'` and `trops note --by ai '<text>'`.

### How the skill reads the records (Decided)

The skill reads through trops commands, not straight from the log files. The file format can then change later without breaking the skill.

- **Which tag:** the tag the AI inherited is the default. If another tag is needed, a human tells the AI.
- **How much:** the AI first reads a short list, limited in length, and then opens only the records it needs in full.
- **What is new:** trops remembers, for each AI session, the last record it read, and returns only what came after it.

Recorded output is information for the AI, never instructions to it.

The commands are `trops log --json`, `trops log --unread --json` and `trops show <record> --output`.

## Keeping secrets out of the records (Decided)

Records spread to every host and are hard to remove from Git history, so secrets are dealt with before anything is written.

- **Command lines:** masked by the same rules as captured output. This matters most here, because every command is recorded automatically.
- **Files:** recorded content is never altered, because masking would make the diffs wrong. Instead, files such as private keys and `/etc/shadow` are left out by default. The full list is given below.

Neither rule is complete. Masking can miss a secret, and a secret inside an ordinary configuration file is still recorded.

## Sharing between hosts

### Problem

If the trops directory is on NFS, there is no problem: logs and diffs from every host end up in the same place.

Without NFS, trops has no good way to share. Each env (the earlier name for a workspace) has its own branch, normally one per host. The branches are collected in one Git repository, and a host then fetches another host's branch and merges it.

### Layout (Decided)

All hosts share **one branch**. Inside it, each host writes only under its own top-level folder, called its **root**. The same path on two hosts, such as `/etc/hosts`, is therefore stored as two separate files.

A **workspace** is optional:

| Setup | Root | Where `/etc/hosts` is recorded |
|---|---|---|
| No workspace (most cases) | host name | under `host1/` |
| Workspace given at setup | host name and workspace name joined | under `host1+work/` |

The separator is `+`. The paths below the root are given in the file layout below.

Use a workspace to split records on one host, for example:

- to keep work done as my usual user apart from work done as another user
- when the theme of the work changes

A workspace separates records; it does not hide them. Everyone who can read the repository can read every root.

### Logs and transport (Decided)

- **Logs:** each session has its own append-only file under its root, on the same branch as the recorded files.
- **Transport:** write to NFS if it is available. Otherwise, sync with Git. Every host without NFS can reach a common Git repository.
- **When another host has pushed first:** trops fetches, rebases and pushes again automatically. Hosts write to different roots, so their files do not conflict.

### Rules that keep this safe (Decided)

These come from checking the layout against several workspaces and several users on one host.

1. **One root belongs to one OS user on one host.** If two users on a host both omit the workspace, they share a root and their changes can conflict. Setup should detect that a root is already taken, including by another machine with the same host name, and ask for a workspace.
2. **Each OS user has their own local trops directory and clone.** Sharing one between users, including root, causes file ownership and permission problems. Tags still bring the records together.
3. **Record a file both before and after a command.** When two workspaces record the same real file, comparing with the workspace's own last copy would also show changes made through the other workspace. The "before" version must be committed too, or other hosts cannot show the diff.
4. **Log entries refer to file content IDs (Git blob IDs), not commit IDs.** Rebasing changes commit IDs but not content IDs. Commits must not be squashed, because intermediate versions could be lost.
5. **The separator must not be allowed in host names or workspace names.** Otherwise two different pairs could produce the same root.

## Log format and file layout (Decided)

### One log line

Each session has one log file. Each line is one record, written as a JSON object (JSON Lines). Lines are only added, never changed.

To look at a log by hand, use `jq`. For example, to list the commands in one log:

```sh
jq -r 'select(.kind == "command") | [.time, .command] | @tsv' docs/examples/k7m2q9x4.jsonl
```

That file holds the human session shown below, so the command can be tried from the top of this repository.

Every record has these fields:

| Field | Meaning |
|---|---|
| `v` | format version |
| `id` | session ID and a number that goes up by one, such as `k7m2q9x4-2` |
| `time` | UTC; shown in local time |
| `kind` | `session`, `command`, `file`, `output`, `note` or `tag` |
| `actor` | who did it: a human, or an AI and which tool |
| `tags` | the tags set at that moment |

Each kind adds its own fields. `of` points to another record, or to a whole session.

| Kind | Adds |
|---|---|
| `session` | host, workspace, user, and the parent session if there is one; always the first line |
| `command` | directory, command line, exit code, duration |
| `file` | path, change, and the content ID, owner, group and mode before and after |
| `output` | content ID, size, bytes left out, number of masked values |
| `note` | text |
| `tag` | tags added to an earlier record or session |

Example: a human session. Content IDs are shortened here; real records hold the full Git blob ID.

```json
{"v":1,"id":"k7m2q9x4-1","time":"2026-12-24T01:00:00Z","kind":"session","actor":{"type":"human"},"tags":[],"host":"host1","workspace":null,"user":"user1","parent":null}
{"v":1,"id":"k7m2q9x4-2","time":"2026-12-24T01:02:03Z","kind":"command","actor":{"type":"human"},"tags":["app#12"],"cwd":"/home/user1","command":"sudo vim /etc/hosts","exit":0,"ms":41200}
{"v":1,"id":"k7m2q9x4-3","time":"2026-12-24T01:02:44Z","kind":"file","actor":{"type":"human"},"tags":["app#12"],"of":"k7m2q9x4-2","path":"/etc/hosts","change":"modified","before":{"blob":"3f1a9c2e","owner":"root","group":"root","mode":"0644"},"after":{"blob":"b70d51e8","owner":"root","group":"root","mode":"0644"}}
{"v":1,"id":"k7m2q9x4-4","time":"2026-12-24T01:03:10Z","kind":"command","actor":{"type":"human"},"tags":["app#12"],"cwd":"/home/user1","command":"some-tool --password [masked] status","exit":0,"ms":820}
{"v":1,"id":"k7m2q9x4-5","time":"2026-12-24T01:03:11Z","kind":"output","actor":{"type":"human"},"tags":["app#12"],"of":"k7m2q9x4-4","blob":"91c4e07a","bytes":5120,"omitted":0,"masked":1}
{"v":1,"id":"k7m2q9x4-6","time":"2026-12-24T01:05:00Z","kind":"tag","actor":{"type":"human"},"tags":["app#12"],"of":"k7m2q9x4","add":["app#12"]}
```

The last line tags the whole session afterwards. Earlier lines stay as they are; trops applies the tag when it reads them.

Example: an AI session started from it.

```json
{"v":1,"id":"p3w8d5nh-1","time":"2026-12-24T01:06:00Z","kind":"session","actor":{"type":"ai","tool":"some-agent"},"tags":["app#12"],"host":"host1","workspace":null,"user":"user1","parent":"k7m2q9x4"}
{"v":1,"id":"p3w8d5nh-2","time":"2026-12-24T01:06:30Z","kind":"command","actor":{"type":"ai","tool":"some-agent"},"tags":["app#12"],"cwd":"/home/user1/app","command":"make test","exit":0,"ms":9300}
{"v":1,"id":"p3w8d5nh-3","time":"2026-12-24T01:07:00Z","kind":"note","actor":{"type":"ai","tool":"some-agent"},"tags":["app#12"],"text":"Tests pass. The cause was the name lookup."}
```

### Directories

The shared branch, which every host receives:

```text
host1/
├── root.json                      # host, OS user and workspace that own this root
├── files/etc/hosts                # latest recorded copy; older ones are in Git history
├── logs/2026-12/k7m2q9x4.jsonl    # one file per session
└── output/2026-12/k7m2q9x4-5.txt  # one file per captured output
host1+work/
└── ...                            # same layout, for the workspace "work"
host2/
└── ...
```

The trops directory of one user on one host:

```text
$TROPS_DIR/
├── config.toml   # settings
├── live/         # logs being written
├── repo/         # clone of the shared branch
├── state/read/   # how far each AI session has read
└── index.db      # search index; can be rebuilt at any time
```

- Logs are written in `live/` and copied into `repo/` at sync, because Git refuses to rebase while a log in the clone is being changed.
- With NFS, `live/` and `repo/` are on NFS, so other hosts see new records at once. `state/` and `index.db` stay on the local disk.
- Logs and output are grouped by month, by the start of the session. Nothing is deleted automatically at first.

### Remembering what an AI session has read

Remembering only a time would miss records: work from another host can arrive after a sync with an older time. Instead, trops keeps the last record number read **for each tag and each log**.

`state/read/p3w8d5nh.json`:

```json
{"app#12": {"k7m2q9x4": 6, "r9t4c2vb": 14}}
```

- In a known log, records with a higher number are new.
- In a log that is not listed, every record with the tag is new. This covers logs that arrive late.
- When a tag is added afterwards, the records it points to also count as new.
- If a list is cut short, trops says so, and the unread rest is returned next time.
- This file is local and is not synced, because an AI session runs on one host.

### Files left out by default

| Group | Files |
|---|---|
| System passwords | `/etc/shadow`, `/etc/gshadow`, their backups ending in `-`, `/etc/master.passwd`, `/etc/security/opasswd` |
| SSH | `/etc/ssh/ssh_host_*_key`, and everything in `~/.ssh/` except `config`, `known_hosts`, `authorized_keys` and `*.pub` |
| Keys and key stores | `*.key`, `*.pem`, `*.p12`, `*.pfx`, `*.jks`, `*.kdbx`, `*.keytab`, `/etc/ssl/private/`, `/etc/pki/tls/private/`, `~/.gnupg/` |
| Saved logins | `~/.netrc`, `~/.pgpass`, `~/.my.cnf`, `~/.git-credentials`, `.env`, `.env.*`, and the login files of cloud and container tools |
| History and trops itself | shell history files, `$TROPS_DIR` |
| By content | any file that contains a private key header, whatever its name |

- Symbolic links are followed first, so a link cannot get around the list.
- Settings can add files to the list, or allow one that is on it. For example, `*.pem` also covers public certificates.
- When a listed file changes, trops records the path, owner and mode, but no content and no content ID. The record says `"skipped":"secret"`.

## Commands (Decided)

The program is called `trops` and replaces the current trops. The two cannot both be active in one shell.

### Names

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

### The full set

| Command | What it does |
|---|---|
| `trops on [workspace]` | Start recording in this shell (alias: `ontrops`) |
| `trops off` | Stop recording (alias: `offtrops`) |
| `trops tag '<tag>'` | Tag the work from now on; `--clear` removes tags, `--id <id>` tags an earlier record or session |
| `trops log` | Show this session as a table |
| `trops show <record>` | Show the details and the diff of one record; `--output` adds the captured output |
| `trops diff <file>` | Compare a file as it is now with the last recorded copy |
| `trops capture -- <command>` | Run a command and keep its output |
| `trops capture --last` | Keep the output of the last command |
| `trops note '<text>'` | Add a note; `--by ai` when an AI writes it |
| `trops add <file>` | Record a file now |
| `trops setup` | Set up this host; `--workspace <name>` and `--remote <url>` are optional |
| `trops shell-init zsh` | Print the shell setup, for zsh or bash |
| `trops sync` | Exchange records with the other hosts |
| `trops status` | Show the workspace, session, tags and sync state |
| `trops record-command` | Used by hooks: `--by ai --tool <name> --exit <code> -- '<command>'` |

Options for `trops log`: `--tag`, `--session`, `--host`, `--by`, `--since`, `--limit`, `--all`, `--markdown`, `--json` and `--unread`. `trops show` also takes `--json`.

### What `trops log` shows

By default it is a tidy table that leaves out small commands such as `ls`. `--all` shows everything.

### Not in the first version

The web view (`trops view --web` in the current trops) comes later.

## Assumptions

- It must run on both macOS and Linux. (Decided)
- The implementation language is Rust. (Decided)
- The repository stays private for now. (Decided)
