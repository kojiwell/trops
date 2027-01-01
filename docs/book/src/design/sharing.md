# Sharing between hosts

## Problem

The older trops could share its directory on NFS: logs and diffs from every host ended up in the same place.

Without NFS, it had no good way to share. Each env (the earlier name for a workspace) had its own branch, normally one per host. The branches were collected in one Git repository, and a host then fetched another host's branch and merged it.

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

- **Logs:** each session has its own file under its root, on the same branch as the recorded files. Lines are only added to it, except when [records are deleted](#deleted-records-decided).
- **Transport:** sync with Git. The common repository is on a server, or in a folder that all hosts can reach, for example on NFS.
- **When another host has pushed first:** trops fetches, rebases and pushes again automatically. Hosts write to different roots, so their files do not conflict.

### How `trops sync` works

1. Copy the new lines of the logs from `live/` into the repository, and commit them.
2. Fetch the shared branch.
3. If it has commits that are not here yet, put the commits of this host after them.
4. Push. If another host has pushed in the meantime, start again at step 2.

- **Recording goes on.** The repository is locked only for steps 1 and 3, which are short. It is never locked while trops waits for the network.
- **It can be stopped at any point and run again.** Step 3 does not use `git rebase`, because commits that are made while a rebase is unfinished can be lost. Instead, trops builds the new commits first and then moves the branch in one step.
- **Every commit is kept**, with its time and message. Only its ID changes. The exception is what [`trops remove`](#deleted-records-decided) deletes.
- **Folders of other hosts are not checked out.** They are in Git, but not in the working directory, because a file name from one system may not be possible on another. To read one by hand: `git -C ~/.local/share/trops/repo show HEAD:host2/files/etc/hosts`.
- **If the shared repository was lost**, create an empty one at the same address. The next sync of each host fills it again.
- **The shared branch is `main`, unless another one is chosen** with `trops setup --branch <name>`. Only this branch is fetched. trops refuses it if it has folders of another kind, such as source code. Files at the top, such as a `README.md`, are fine.
- Many single objects are packed into one file after a sync. Only `trops remove` removes something from the repository.

### Before the first send (Decided)

What has been sent to a shared repository is hard to take back. So trops shows what it is and asks, before a host sends anything to a repository and branch for the first time.

- **What is shown:** the number of records, and every file whose content is in the commits to be sent. This is read from these commits, and not from the records. So it has files that were deleted later, content from before a change of the settings, and files of other hosts that would be sent along to another repository.
- **What comes later:** the question also says that new records are sent by themselves from then on, and how to send only by hand. This is left out if the sync is manual already.
- **What the permission is for:** the address of the repository together with the branch. After a change of either, trops asks again. One that was allowed before stays allowed. A copy of the repository at another address is a new one, whatever it has.
- **When nobody can answer,** which means that the input is not a terminal, nothing is sent and `trops sync` fails. `--yes` answers the question in advance, and does not override any other check. The list is still printed.
- **In the background,** nothing is sent until it is allowed, without a message at the prompt. `trops status` shows it.
- **Receiving does not need the permission,** because it shows nothing to others.
- **While trops waits for the answer,** it holds no lock, so recording and other syncs go on. Directly before the push, it compares what is to be sent with what was shown. If there is the content of another file, or if the repository or the branch was changed, it asks again. More records, and new versions of a file that was shown, are fine.
- **Where it is kept:** `state/allowed.json`, as hashes, because an address can contain a password. It is written after the first push that worked, or by `trops setup --yes`.
- **Hosts that shared before trops asked** have no such file. If the shared branch, as it was known at the last sync, has a folder that this host has written, it counts as allowed. To have only fetched the records of others does not count. This is looked at once, and then written down.

### Deleted records (Decided)

[`trops remove`](commands.md#deleting-records) deletes single records, or those of files with their content. [Deleting records for good](../deleting-records.md) explains it for users. What this means for Git depends on whether it was sent:

- **Commits that were not sent yet** are replaced by copies without the deleted content. The time and the message stay, but a message with the name of a deleted file does not: it becomes `Record a file`, without the tags. Commits with nothing else in them are left out. Then everything that nothing leads to any more is removed from the repository on this host. Content that a record still mentions stays, also if no commit has it.
- **Commits that were sent** are not changed. A new commit takes the files and the kept output away, and empties the lines in the logs. The next sync sends it. So the history of the shared branch only goes forward, and no other host has a problem with it.
- **If a push was stopped,** nobody knows whether it has arrived. Its commits count as sent until the next sync. If they are not there, they are replaced then.
- **Another repository or branch** does not get what was deleted, although it is in the history of the earlier one. Before these commits are sent, trops takes it out. This works on the host where it was deleted. The history on other hosts still has it.
- **What stays:** the history of the shared repository, and the copies of it on all hosts. trops does not change them.

What is to be deleted is written to `state/deleted.json` first. Every step can be done again, so if trops is stopped, the next `trops remove` or sync finishes it. While it works, no sync runs, and commands that change files wait for it before they are recorded.

### Changing the branch (Decided)

`trops setup --branch <name>` on a host that already shares its records:

1. Wait until no sync is running on this host. It could send the records of one branch to the other. A change of only the repository waits too.
2. Fetch the new branch, and refuse it if it has other things or if another machine uses the name of this host there. The old branch then stays in use.
3. Remember the newest commit of this host, for each of its roots.
4. Make a new history with all commits of this host, but only with its own folders. So the records of the other hosts, and the history of the old branch, do not get into the new one.
5. Change the address and the branch in one step.

The next sync puts these commits after those of the new branch, as always. Before that, it [asks](#before-the-first-send-decided).

- **If it is stopped before step 5,** the old branch is still in use, and the next sync works as usual.
- **Going back:** the commits of the new history have other IDs than those in the old branch. With the commit from step 3, trops still knows that the folder there is its own. It then only sends what is new since the change.
- **The old branch is not changed.** trops does not know whether other hosts still need it.

### Hosts with the same home directory (Decided)

Hosts often have the same home directory on NFS. Each host then has its own trops directory in it, and a bare Git repository next to them is the common one:

| Place | What it is |
|---|---|
| `~/.local/share/trops/host1/` | the trops directory of `host1` |
| `~/.local/share/trops/host2/` | that of `host2` |
| `~/.local/share/trops-shared.git` | the shared repository |

- **Why not one directory for all:** its files say who works there, which tags are set and which command is running. Two hosts would mix them up, and their work would count as that of one host.
- **Why not the local disk:** not every host has a place there that is private and is kept. A shell with its home on NFS depends on NFS anyway. If NFS does not answer, such a shell may have to wait until it is back. This was accepted. A host can avoid it with `TROPS_DIR` on its own disk.
- **How the directory is chosen:** the first of these that fits is used, so that nobody has to think of it.
  1. `TROPS_DIR`, if it is set.
  2. `~/.local/share/trops`, if it is a trops directory itself. Versions up to 1.0.0-alpha.3 did not add the name of the host, and such a setup goes on without a change.
  3. The directory with the name of this host, `~/.local/share/trops/<host>`.
  4. On a disk of this computer: the only one that is there, with another name. The name of a computer can change with the network that it is in, and recording must not stop because of this. On a network disk, it can be the directory of another host, so it is not used.
  5. Otherwise `~/.local/share/trops/<host>`, which `trops setup` creates.
- **The warning:** `trops setup` and `trops status` warn if the directory was set up under another host name. They only do so if it is on a disk that is reached through the network.
- **Several hosts at once:** each host only writes to its own directory. In the shared repository, Git lets one push at a time move the branch. The others fetch and try again.
- **Tried with two hosts on NFS 4.2:** a new record was visible on the other host after 3 to 7 seconds. When both hosts recorded at the same time, nothing was lost. While NFS did not answer, a shell with its trops directory there waited, and went on by itself afterwards. With the directory on its own disk, it did not wait.

## Rules that keep this safe (Decided)

These come from checking the layout against several workspaces and several users on one host.

1. **One root belongs to one OS user on one host.** If two users on a host both omit the workspace, they share a root and their changes can conflict. Setup detects that a root is already taken, including by another machine with the same host name, and asks for a workspace. See [below](#when-a-root-is-already-taken).
2. **Each OS user has their own local trops directory and clone.** Sharing one between users, including root, causes file ownership and permission problems. Tags still bring the records together.
3. **Record a file both before and after a command.** When two workspaces record the same real file, comparing with the workspace's own last copy would also show changes made through the other workspace. The "before" version must be committed too, or other hosts cannot show the diff.
4. **Log entries refer to file content IDs (Git blob IDs), not commit IDs.** Rebasing changes commit IDs but not content IDs. Commits must not be squashed, because intermediate versions could be lost.
5. **The separator must not be allowed in host names or workspace names.** Otherwise two different pairs could produce the same root.

## When the sync runs

- **At `trops log`** (Decided): trops first fetches what the other hosts have sent, and then sends the records of this host. It waits at most 2 seconds for the first part. After that, it shows the log, and the sync goes on in the background.
- **By hand:** `trops sync`, at any time.
- **After commands** (Decided): new records are sent in the background, at most once in 5 minutes. If the shared repository is a folder, it is once in 5 seconds, because asking it costs little. If the last sync was less than that ago, a program in the background waits for the rest of that time. So the last commands before a break are sent too, and hosts where nobody runs `trops log` are covered.

None of these sends anything before [the first send was allowed](#before-the-first-send-decided).

The prompt never waits for the network. If a sync fails, `trops status` says why, and the next command or `trops log` tries again, without waiting for it. A sync in the background cannot ask for a password, and it is stopped after 2 minutes. `seconds` below `[sync]` in `config.toml` changes the 5 minutes or 5 seconds.

### Automatic or manual (Decided)

- **Automatic is the default.** Records that arrive without anyone thinking of it are what trops is for, and nothing is sent before a person has allowed the first send.
- **`trops setup --sync manual`** leaves only `trops sync`. `trops log` then neither fetches nor sends, and shows what is here. `trops sync` does not ask each time: whoever runs it wants to send. `trops setup --sync automatic` goes back.
- **The setting** is `automatic` below `[sync]` in `config.toml`. The command changes only this line, or adds it, and keeps everything else in the file. If the file is written in a way that it cannot change safely, such as `sync = { automatic = true }`, it changes nothing and says what to write.
- **A sync in the background that is waiting** for its time looks at the setting again before it sends. One that is already running goes on.
- **To look first:** [`trops log --unsent`](commands.md#what-was-not-sent-yet-decided).

## When a root is already taken

Everything that a host has sent is also part of its own Git history, or of the one that it had before [it changed the branch](#changing-the-branch-decided). If the shared branch has something else in the same root, it came from another machine. This also happens if the trops directory of a host was deleted and set up again, or went back to an older backup.

- **At setup:** `trops setup` asks the shared repository, and refuses the name before it creates anything. Without a network, setup works, and the first sync finds out.
- **At a sync**, for example if two machines were set up at the same moment: the first one keeps the name. On the other one, nothing is sent, and trops advises a workspace.
- **After `trops setup --workspace <name>`**, that host sends only the new root. What it recorded under the taken name stays on that host, where it can still be looked up. That name can no longer be used there, so nothing is recorded under it by accident.
