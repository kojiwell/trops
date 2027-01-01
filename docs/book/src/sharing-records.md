# Sharing records between hosts

Each host keeps its own records. With `trops sync`, the hosts exchange them through one Git repository that all of them can reach.

## Set it up

The records hold the content of the files that change. If you work on source code that not everyone with access to the records may see, first tell trops on every host where it is, before the records are shared:

```sh
trops no-content add ~/workspace
```

trops then only records which files change there, and when. Content that was recorded before is still sent. All hosts need a version later than 1.0.0-alpha.3 for this.

1. Create an empty repository that is only for trops. **It must be private:** the records hold your command lines and the content of the files that you edit.
2. On every host, run:

   ```sh
   trops setup --remote git@host9:records.git
   trops sync
   ```

   The first `trops sync` shows what it would send, and asks. See [Before the first send](#before-the-first-send).

If the hosts have the same home directory, first read [Hosts with the same home directory](#hosts-with-the-same-home-directory). This is also needed with a repository on a server.

`trops` uses your own Git and SSH, so `git ls-remote <url>` must work first.

If another machine with the same name already shares its records there, trops says so. Choose a workspace on this one, and use it from then on:

```sh
trops setup --workspace lab --remote git@host9:records.git
trops on lab
```

## Before the first send

What has been sent is hard to take back. So before a host sends anything to a shared repository and branch for the first time, trops shows the number of records and every file whose content would be sent, and asks:

```text
To send to git@host9:records.git, branch main: 409 records, and the content of 2 files, with their earlier versions:
  /etc/hosts
  /home/user1/backup.tgz
Everyone who can read this repository can read all of it. It is hard to take back.
From then on, new records are sent by themselves.
To send only by hand: trops setup --sync manual
Send this? [y/N]
```

- **Until you say yes, nothing is sent,** also not in the background. The records of the other hosts are fetched all the same. `trops status` shows that it is waiting.
- **To only look:** `trops sync --dry-run` shows the list and sends nothing. It also works later, for what is new.
- **In a script,** nobody can answer. `trops sync` then sends nothing, and ends with an error. If you want it to send, allow it with `trops sync --yes`, or together with the setup: `trops setup --remote <url> --yes`. The list is still printed.
- **After that, trops does not ask again,** and new records are sent by themselves, unless you have chosen [to send only by hand](deleting-records.md#look-at-the-records-before-they-are-sent). After a change of the repository or the branch, it asks for the new one. One that was allowed before stays allowed.
- **After an update from version 1.0.0-alpha.7 or older,** a host that has already sent its records goes on without a question.
- **Look for archives.** Versions later than 1.0.0-alpha.7 record `*.tgz`, `*.tar.gz` and `*.zip` [without their content](design/log-format.md#files-left-out-by-default). Content that was recorded before is still there, and the list shows it. The same goes for [other binary files](design/commands.md#binary-files), such as databases, with versions later than 1.0.0-alpha.11.

## Use another branch than main

trops shares the records on the branch `main`. Choose another one if you may not push to `main`, if `main` has something else, or if one repository holds the records of several teams, each on its own branch:

```sh
trops setup --remote git@host9:records.git --branch trops
```

- **All hosts that share their records need the same branch.** The records of a host on another branch are not seen. `trops status` shows the branch.
- **The branch does not have to exist.** The first sync creates it, without the history of `main`.
- **It must be only for trops.** trops refuses a branch that has other folders, such as source code.
- **Versions up to 1.0.0-alpha.5 only use `main`.** Update trops on every host first.

> **A branch does not keep records secret.** Everyone who can read the repository can usually read all of its branches. If a team must not see the records of another one, use two repositories.

It is possible to keep the records in a repository with source code, but not recommended. Everyone who clones it gets the records too, and they become public if the repository does.

To change the branch later, leave out `--remote`:

```sh
trops setup --branch trops
trops sync
```

- All records of this host are sent to the new branch, also those that were sent to the old one. trops first [shows them and asks](#before-the-first-send).
- The old branch stays as it is. trops deletes nothing there.
- The records of the other hosts are not seen here until they change to the new branch too.
- To go back, choose the old branch in the same way.

## Hosts with the same home directory

If several hosts have the same home directory, for example on NFS, **each host needs a trops directory of its own**. trops takes care of this: without `TROPS_DIR`, the directory has the name of the host. A repository next to them brings the records together, so no server for Git is needed:

```text
~/.local/share/
├── trops/host1/         # the trops directory of host1
├── trops/host2/         # that of host2
└── trops-shared.git/    # what the hosts exchange
```

> **Up to version 1.0.0-alpha.3,** trops does not add the name of the host. With such a version, first put this line into `~/.bashrc` or `~/.zshrc`, **before** the one with `trops shell-init`. It can stay there after an update.
>
> ```sh
> export TROPS_DIR="$HOME/.local/share/trops/$(uname -n | cut -d. -f1)"
> ```

If you have used trops in this home directory before, first [move what is there](#if-you-have-used-trops-there-before).

1. Create the shared repository. Do this once, on any of the hosts:

   ```sh
   git init --bare -b main ~/.local/share/trops-shared.git
   chmod 700 ~/.local/share/trops-shared.git
   ```

2. **On every host,** open a new terminal and run:

   ```sh
   trops setup --remote ~/.local/share/trops-shared.git
   trops sync
   trops status
   ```

   `trops sync` first [shows what it would send, and asks](#before-the-first-send). Unless you set `TROPS_DIR`, `Directory` in the last output must end with the name of this host.

From then on, `trops log --tag 'app#12'` shows the work of all hosts. New records are usually visible on the other hosts within 10 seconds, because the repository is a folder. Any folder that all hosts can reach works in the same way, also if they have different home directories.

A repository on a server, such as `git@host9:records.git`, works too. Then leave out step 1, and give its address in step 2.

### What to watch out for

- **Never let two hosts use the same directory,** also not with a repository on a server. trops first writes to its directory, and only then sends the records. The name of the host is saved there by the first `trops setup`. The work of all hosts would count as that of this one, and the changes of `/etc/hosts` on two hosts would look like those of one file. This is hard to separate later.
- **If you set `TROPS_DIR` yourself,** no other host may use the same place, because trops uses it as it is. The same path is fine if it is on the disk of each host.
- **If `~/.local/share/trops` was set up by version 1.0.0-alpha.3 or older,** all hosts go on using it until you [move it](#if-you-have-used-trops-there-before).
- **Do not rely on the warning.** `trops setup` and `trops status` warn if the directory was set up on another host, but trops goes on recording.
- **Two hosts with the same short name,** such as `host1.lab1` and `host1.lab2`, get the same directory, without a warning. Set `TROPS_DIR` to a different place on each of them, and give them [a workspace](#set-it-up).
- **If NFS does not answer,** a shell can wait at a command until NFS is back, because trops writes its records there. Nothing is lost. The other hosts get the records soon after NFS is back.
- **Install trops on the disk of each host,** such as in `/usr/local/bin`, if you change files that only root can read. This is about files with a mode such as `0600`, also when you edit them with `sudo vim <file>`. trops reads them as root, but an NFS server usually gives root only the rights that everyone has (`root_squash`). So it depends on where the `trops` program is:

  | Place of the `trops` program | Difference of such a file |
  |---|---|
  | The disk of the host, such as `/usr/local/bin` | recorded |
  | A home directory on NFS that everyone can pass through, such as mode `755` | recorded |
  | A home directory on NFS that is closed to others, such as mode `700` or `750` | **not recorded** |

  - In the last case, each shell says once that root cannot run trops, and `trops log` marks the file as `unreadable`. The command, the time, the path, the owner and the mode are still recorded. In a directory that only root can enter, only the command is.
  - To move the program out of the home directory, run this on every host, then `cargo uninstall trops` once, and open new shells:

    ```sh
    cat ~/.cargo/bin/trops | sudo install -m 755 /dev/stdin /usr/local/bin/trops
    ```

  - Files that everyone can read, such as `/etc/hosts`, are not affected.
  - Up to version 1.0.0-alpha.4, the difference is never recorded if `TROPS_DIR` is on NFS.
- **An older `config.toml`** can have the line `seconds = 300`. If the shared repository is a folder, remove the line to send after 5 seconds.

### Or keep it on the disk of each host

If each host has a place on its own disk that is private and is kept, recording does not wait for NFS. Only the exchange does, and it runs in the background. The path can be the same on all hosts, because each one has its own disk.

1. On every host, create the directory. This example needs the rights of an administrator:

   ```sh
   sudo install -d -m 700 -o "$USER" -g "$(id -gn)" "/data/$USER/trops"
   ```

2. In `~/.bashrc` or `~/.zshrc`, add this line **before** the one with `trops shell-init`, and go on with the steps above:

   ```sh
   export TROPS_DIR="/data/$USER/trops"
   ```

- **Check that the disk belongs to the host:** `df -h /data` must not show a file server. Otherwise the hosts share the directory again.
- **Do not use a place that is cleaned up,** such as `/tmp`, or that is lost when the host is installed again.
- **Set `TROPS_DIR` everywhere that trops runs.** A program that does not read `~/.bashrc` or `~/.zshrc`, such as a scheduled job or an AI tool that was not started from a shell, does not know it. trops then looks in `~/.local/share/trops`.
- **Records that were not sent yet are only on this disk.** Run `trops sync` before you remove a host.
- **If the host already has a directory in the shared home,** move it instead of creating a new one, because its name is taken in the shared repository. Run `trops off` in the shells of the host and leave the AI tools that trops records. Then, for `host1`, if `/data/$USER/trops` does not exist yet:

  ```sh
  mv ~/.local/share/trops/host1 "/data/$USER/trops"
  ```

### If you have used trops there before

This is only needed if there is a file `~/.local/share/trops/config.toml`. The directory then becomes that of one host. No record is lost. Run `trops off` in all shells on all hosts first, and leave the AI tools that trops records. Then find out the name to use:

```sh
grep '^host' ~/.local/share/trops/config.toml
```

If it says `host1`:

```sh
mv ~/.local/share/trops ~/.local/share/trops-before
mkdir -m 700 ~/.local/share/trops
mv ~/.local/share/trops-before ~/.local/share/trops/host1
```

**Wait a minute** before you go on, because NFS can still show the old place on the other hosts. There, `ls ~/.local/share/trops` must show only `host1`.

Then go on with step 1 of [Hosts with the same home directory](#hosts-with-the-same-home-directory). If other hosts have used the directory too, their earlier work stays under the name `host1`.

## Several users on one host

Each user needs a trops directory of their own, also `root`. If they share their records through the same repository, **all but one of them need a workspace**, because the name of the host can only be used once there. For example, for work in a shell of `root`:

1. As the usual user, set up trops as [above](#set-it-up), and run `trops sync`.
2. Open a shell of `root` with `sudo -i`. The `trops` program must be in its `PATH`, for example in `/usr/local/bin`, and the line with `trops shell-init` in its `~/.bashrc` or `~/.zshrc`. Then run there:

   ```sh
   trops setup --workspace root --remote git@host9:records.git
   trops sync
   trops on root
   ```

   `root` needs access to the repository too. The name of the workspace is your choice, and `trops on` needs it each time.

From then on, both see the work of each other after a sync:

- `trops log --tag 'app#12'` shows it in one table, and says which user did what.
- `trops log /etc/app.conf` also shows the changes of the other user, [where they fit](design/commands.md#changes-by-others-on-this-host-decided). Before the sync, they are only `(changed outside trops)`.

Some things to know:

- **For `sudo` in front of a command, this is not needed.** `sudo vim /etc/hosts` in your own shell is recorded as your work.
- **Without a workspace,** `trops setup` of the second user refuses the name, so nothing gets mixed up.
- **Everyone who can read the repository can read the records of `root`,** also the content of files that only `root` may read.
- **Do not set `TROPS_DIR` to the same place for two users.** trops refuses the directory of another user.

## Use it

After [the first send](#before-the-first-send), nothing has to be done by hand:

- `trops log` first fetches the records of the other hosts. It waits at most 2 seconds for them.
- After commands, new records are sent in the background, at most once in 5 minutes, or in 5 seconds if the shared repository is a folder.

To do it now:

```sh
trops sync      # send the new records of this host, and fetch those of the others
trops status    # when the last sync was, and how many records wait to be sent
trops log --unsent   # which ones these are
```

Then look up the work of all hosts, for example by a tag:

```sh
trops log --tag 'app#12'          # from every host, in one table
trops log --host host2 --since 1d
trops show r9t4c2vb-2             # with the diffs, also from another host
trops tag --id r9t4c2vb-2 'app#12'  # tag work of another host; needs trops on
```

To set up this host like another one, look at the files that were recorded there:

```sh
trops files --host host2 /etc        # which files were changed on host2
trops diff /etc/hosts --host host2   # what is different here
trops show /etc/hosts --host host2   # what is in it there
```

This shows what was recorded, and not the files as they are on `host2` now. [More about it](design/commands.md#the-files-of-another-host).

- `Received: 0 records` often means that a sync in the background was faster. The lines below it say how many records of each host are already here.
- All hosts should use the same version of trops.
- It is safe to stop a sync and run it again, and to work in other shells meanwhile.
- If there is no network, nothing is lost. The records are sent with the next sync that works.
- Before you shut down a host, run `trops sync` to send the last records at once. Otherwise they are sent the next time that you use trops there.
- A sync in the background cannot ask for a password. Use an SSH key with an agent, or a credential helper of Git.
- To share your records without the words of your requests to an AI, set [`first_line = false`](ai-tools.md#find-an-earlier-request) before you send them. A new setup keeps the first line of each request.
- To sync only by hand, run `trops setup --sync manual`. `trops setup --sync automatic` goes back. By hand, you can [look at the records before they are sent](deleting-records.md#look-at-the-records-before-they-are-sent).
- With a tag such as `owner/app#12`, a server such as GitHub can show the commits with changed files in that issue. Those who can read the issue may then see the paths and the tags. [More about it, and how to turn it off](design/commands.md#tags-and-the-issues-of-a-git-server-decided).
- Everyone who can read the repository can read the records of every host. Once sent, a secret stays in the history of the repository, also after `trops remove`. [Deleting records for good](deleting-records.md) says what to do. See [Secrets](design/secrets.md) for what trops leaves out.

How it works is described in [the design](design/sharing.md#how-trops-sync-works).
