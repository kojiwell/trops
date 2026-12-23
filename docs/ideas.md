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
| Human and AI work in the same log | Decided as a goal; how to do it is open |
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

**Open:**

- How command output is captured.
- How AI work is recorded.
- How the skill reads the records.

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
