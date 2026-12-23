# Sharing between hosts

## Problem

If the trops directory is on NFS, there is no problem: logs and diffs from every host end up in the same place.

Without NFS, trops has no good way to share. Each env (the earlier name for a workspace) has its own branch, normally one per host. The branches are collected in one Git repository, and a host then fetches another host's branch and merges it.

## Layout (Decided)

All hosts share **one branch**. Inside it, each host writes only under its own top-level folder, called its **root**. The same path on two hosts, such as `/etc/hosts`, is therefore stored as two separate files.

A **workspace** is optional:

| Setup | Root | Where `/etc/hosts` is recorded |
|---|---|---|
| No workspace (most cases) | host name | under `host1/` |
| Workspace given at setup | host name and workspace name joined | under `host1+work/` |

The separator is `+`. The paths below the root are listed in [Directories](log-format.md#directories).

Use a workspace to split records on one host, for example:

- to keep work done as my usual user apart from work done as another user
- when the theme of the work changes

A workspace separates records; it does not hide them. Everyone who can read the repository can read every root.

## Logs and transport (Decided)

- **Logs:** each session has its own append-only file under its root, on the same branch as the recorded files.
- **Transport:** write to NFS if it is available. Otherwise, sync with Git. Every host without NFS can reach a common Git repository.
- **When another host has pushed first:** trops fetches, rebases and pushes again automatically. Hosts write to different roots, so their files do not conflict.

## Rules that keep this safe (Decided)

These come from checking the layout against several workspaces and several users on one host.

1. **One root belongs to one OS user on one host.** If two users on a host both omit the workspace, they share a root and their changes can conflict. Setup should detect that a root is already taken, including by another machine with the same host name, and ask for a workspace.
2. **Each OS user has their own local trops directory and clone.** Sharing one between users, including root, causes file ownership and permission problems. Tags still bring the records together.
3. **Record a file both before and after a command.** When two workspaces record the same real file, comparing with the workspace's own last copy would also show changes made through the other workspace. The "before" version must be committed too, or other hosts cannot show the diff.
4. **Log entries refer to file content IDs (Git blob IDs), not commit IDs.** Rebasing changes commit IDs but not content IDs. Commits must not be squashed, because intermediate versions could be lost.
5. **The separator must not be allowed in host names or workspace names.** Otherwise two different pairs could produce the same root.
