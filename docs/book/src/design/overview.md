# Overview

trops is a from-scratch redesign of [trops-legacy](https://github.com/kojiwell/trops-legacy), built together with AI. The goal is to match or exceed what trops-legacy does.

This part of the book records the design, and how far each part of it is agreed. Each section is marked with its status:

- **Decided**: agreed. Change it only on purpose.
- **Proposal**: a concrete idea on the table, not agreed yet.
- **Open**: still under discussion.

## Purpose (Decided)

Record the commands I run and the diffs of the files I change, without having to think about it.

- Log when a file was edited, which file it was, and its owner and mode.
- Show the log as a table when I want to look at it.

## Key properties (Decided)

### Each session has its own ID

Each session has its own trops ID. When several terminals are open, for example in tmux, and each is used for a different job, their records stay separate.

### Tags link related work

A tag can refer to a GitHub issue or a Backlog.md task ID. Work done in different sessions, or on different hosts, can then be looked up together by the same tag. If the records are shared through a Git server, it can also [link the changed files to the issue](commands.md#tags-and-the-issues-of-a-git-server-decided).

## What was unsatisfying in trops

Even after setting it up, the information was hard to bring together in one place. This may be because trops tries to cover a lot of ground.

## Assumptions

- It must run on both macOS and Linux. (Decided)
- The implementation language is Rust. (Decided)
- The repository is public. (Decided)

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
| Hooks for the first AI tool: a plugin in `integrations/claude-code/` | Decided |
| How the files that an AI edits are recorded: `trops record-file`, called before and after | Decided |
| How file changes are found, and how files of root are read | Decided |
| `trops log` shows a tidy table by default: its columns, and the small commands it leaves out | Decided |
| With a tag set, `trops log` shows the work with this tag from all sessions | Decided |
| Without a tag, `trops log` shows this session and all work that is connected to it, of people and AI tools, on all hosts | Decided |
| No web view in the first version | Decided |
| Runs on both macOS and Linux | Decided |
| Repository is public | Decided |
| All documentation in this repository is in English | Decided |
| Documentation is a book, built with mdBook | Decided |
| Implementation language: Rust | Decided |
| Sharing between hosts: one branch, one folder per host | Decided |
| The shared branch is `main`, unless another one is chosen | Decided |
| Optional workspace to split records on one host | Decided |
| Rules that keep the sharing layout safe | Decided |
| Sync when `trops log` is run, and after commands | Decided |
