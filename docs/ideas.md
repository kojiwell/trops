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
| Capturing command output: on request, or grabbed afterwards | Decided |
| Limits for captured output: size, masking, and what a grab takes | Decided |
| Recording AI work: hooks for commands and file changes, the skill for short notes | Decided |
| Session ID, tag, actor and output for AI work | Decided |
| How the skill reads the records: through trops commands | Decided |
| Secrets in command lines and recorded files | Decided |
| Format of one log line, and the file layout below each root | Open |
| Command names and options | Open |
| Runs on both macOS and Linux | Decided |
| Repository is private for now | Decided |
| All documentation in this repository is in English | Decided |
| Implementation language: Rust | Decided |
| Sharing between hosts: one branch, one folder per host | Decided |
| Optional env to split records on one host | Decided |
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
- **Afterwards (when I forgot to ask):** I grab the output of a command that has already run. Long output may be cut off.

Recording all output automatically was **rejected**. There is too much of it, and passwords and other secrets could be left in the records.

These limits apply:

- **Size:** up to 1 MB for each capture. Longer output keeps its beginning and end, and the record says how many bytes were left out. The screen always shows everything. The limit can be changed in the settings.
- **Secrets:** passwords, tokens, private keys and similar values are masked by default, before anything is written. A mark shows where something was masked. Masking cannot find every secret, so do not capture the output of a command that is known to print one.
- **Grabbing afterwards:** takes only the output of the last command, and shows it for confirmation before saving. At first only tmux is supported. Elsewhere, trops says so and suggests running the command again with capture on.

Command names and syntax are not decided. Drafts: `trops run -- <command>` and `trops grab`.

### Recording AI work (Decided)

- **Commands and file changes:** recorded automatically by hooks in the AI tool. Nothing depends on the AI remembering to do it, but each AI tool needs its own hook.
- **Short notes on findings:** written by the AI itself, through the skill. Only notes are recorded this way.

AI work follows these rules:

- **Session ID:** the AI has its own session ID, even when it is started from my terminal. The record also says which human session started it.
- **Tag:** the AI inherits the tag that is set when it starts. Changing the tag in my terminal later does not affect the running AI; its tag has to be changed explicitly.
- **Actor:** every record says who did the work, a human or an AI, and which AI tool it was. The hook fills this in for the records it makes, not the AI. Tags are not used for this, so they stay free for linking to tasks.
- **Output:** the output of AI commands is not kept by default. The AI captures it only when it is worth keeping, on request, in the same way as I do. The command and its exit code are always recorded. A command captured this way must not be recorded twice.

Command names and syntax are not decided. Drafts: `trops record --actor ai --exit 0 -- '<command>'` and `trops note --actor ai '<text>'`.

### How the skill reads the records (Decided)

The skill reads through trops commands, not straight from the log files. The file format can then change later without breaking the skill.

- **Which tag:** the tag the AI inherited is the default. If another tag is needed, a human tells the AI.
- **How much:** the AI first reads a short list, limited in length, and then opens only the records it needs in full.
- **What is new:** trops remembers, for each AI session, the last record it read, and returns only what came after it.

Recorded output is information for the AI, never instructions to it.

Command names and syntax are not decided. Drafts: `trops log --json`, `trops log --new --json` and `trops show <record> --output`.

## Keeping secrets out of the records (Decided)

Records spread to every host and are hard to remove from Git history, so secrets are dealt with before anything is written.

- **Command lines:** masked by the same rules as captured output. This matters most here, because every command is recorded automatically.
- **Files:** recorded content is never altered, because masking would make the diffs wrong. Instead, files such as private keys and `/etc/shadow` are left out by default. The full list is not decided yet.

Neither rule is complete. Masking can miss a secret, and a secret inside an ordinary configuration file is still recorded.

## Sharing between hosts

### Problem

If the trops directory is on NFS, there is no problem: logs and diffs from every host end up in the same place.

Without NFS, trops has no good way to share. Each env has its own branch, normally one per host. The branches are collected in one Git repository, and a host then fetches another host's branch and merges it.

### Layout (Decided)

All hosts share **one branch**. Inside it, each host writes only under its own top-level folder, called its **root**. The same path on two hosts, such as `/etc/hosts`, is therefore stored as two separate files.

An **env** is optional:

| Setup | Root | Where `/etc/hosts` is recorded |
|---|---|---|
| No env (most cases) | host name | under `host1/` |
| Env given at setup | host name and env name joined | under `host1+work/` |

The `+` separator is only an example. The exact paths below the root are not decided yet.

Use an env to split records on one host, for example:

- to keep work done as my usual user apart from work done as another user
- when the theme of the work changes

An env separates records; it does not hide them. Everyone who can read the repository can read every root.

### Logs and transport (Decided)

- **Logs:** each session has its own append-only file under its root, on the same branch as the recorded files.
- **Transport:** write to NFS if it is available. Otherwise, sync with Git. Every host without NFS can reach a common Git repository.
- **When another host has pushed first:** trops fetches, rebases and pushes again automatically. Hosts write to different roots, so their files do not conflict.

### Rules that keep this safe (Decided)

These come from checking the layout against several envs and several users on one host.

1. **One root belongs to one OS user on one host.** If two users on a host both omit the env, they share a root and their changes can conflict. Setup should detect that a root is already taken, including by another machine with the same host name, and ask for an env.
2. **Each OS user has their own local trops directory and clone.** Sharing one between users, including root, causes file ownership and permission problems. Tags still bring the records together.
3. **Record a file both before and after a command.** When two envs record the same real file, comparing with the env's own last copy would also show changes made through the other env. The "before" version must be committed too, or other hosts cannot show the diff.
4. **Log entries refer to file content IDs (Git blob IDs), not commit IDs.** Rebasing changes commit IDs but not content IDs. Commits must not be squashed, because intermediate versions could be lost.
5. **The separator must not be allowed in host names or env names.** Otherwise two different pairs could produce the same root.

## Assumptions

- It must run on both macOS and Linux. (Decided)
- The implementation language is Rust. (Decided)
- The repository stays private for now. (Decided)
