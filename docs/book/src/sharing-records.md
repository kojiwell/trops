# Sharing records between hosts

Each host keeps its own records. With `trops sync`, the hosts exchange them through one Git repository that all of them can reach.

## Set it up

1. Create an empty repository that is only for trops. **It must be private:** the records hold your command lines and the content of the files that you edit.
2. On every host, run:

   ```sh
   trops setup --remote git@host9:records.git
   trops sync
   ```

If the hosts have the same home directory, first read [Hosts with the same home directory](#hosts-with-the-same-home-directory). This is also needed with a repository on a server.

`trops` uses your own Git and SSH, so `git ls-remote <url>` must work first.

If another machine with the same name already shares its records there, trops says so. Choose a workspace on this one, and use it from then on:

```sh
trops setup --workspace lab --remote git@host9:records.git
trops on lab
```

## Hosts with the same home directory

If several hosts have the same home directory, for example on NFS, they need no server for Git. **Each host gets a trops directory of its own**, and a repository next to them brings the records together:

```text
~/.local/share/
├── trops/host1/         # the trops directory of host1
├── trops/host2/         # that of host2
└── trops-shared.git/    # what the hosts exchange
```

If you have used trops in this home directory before, first [move what is there](#if-you-have-used-trops-there-before).

1. In `~/.bashrc` or `~/.zshrc`, add this line **before** the one with `trops shell-init`:

   ```sh
   export TROPS_DIR="$HOME/.local/share/trops/$(uname -n | cut -d. -f1)"
   ```

2. Create the shared repository. Do this once, on any of the hosts:

   ```sh
   git init --bare -b main ~/.local/share/trops-shared.git
   chmod 700 ~/.local/share/trops-shared.git
   ```

3. **On every host,** open a new terminal and run:

   ```sh
   trops setup --remote ~/.local/share/trops-shared.git
   trops sync
   ```

From then on, `trops log --tag 'app#12'` shows the work of all hosts. New records are usually visible on the other hosts within 10 seconds, because the repository is a folder. Any folder that all hosts can reach works in the same way, also if they have different home directories. Then the line in step 1 is not needed.

### `TROPS_DIR` in a home directory on NFS

What matters is where `TROPS_DIR` is, and not where the shared repository is. trops first writes to `TROPS_DIR`, and only then sends the records. So the following is also true if the shared repository is on a server, such as `git@host9:records.git`.

- **Never let two hosts use the same directory.** The name of the host is saved there by the first `trops setup`. The work of all hosts would count as that of this one, and the changes of `/etc/hosts` on two hosts would look like those of one file. This is hard to separate later.
- **Do not rely on the warning.** `trops setup` and `trops status` warn if the directory was set up on another host, but trops goes on recording. After the setup, check on every host that `Directory` in `trops status` ends with the name of that host.
- **Set `TROPS_DIR` everywhere that trops runs.** A program that does not read `~/.bashrc` or `~/.zshrc`, such as a scheduled job or an AI tool that was not started from a shell, does not know it. Without it, trops looks in `~/.local/share/trops`.
- **Two hosts with the same short name,** such as `host1.lab1` and `host1.lab2`, would get the same directory from the line in step 1, without a warning. Give each of them a directory with another name, and [a workspace](#set-it-up).
- **If NFS does not answer,** a shell can wait at a command until NFS is back, because trops writes its records there. Nothing is lost. The other hosts get the records soon after NFS is back.
- **An older `config.toml`** can have the line `seconds = 300`. If the shared repository is a folder, remove the line to send after 5 seconds.

### Or keep it on the disk of each host

If each host has a place on its own disk that is private and is kept, this is simpler. The path can then be the same on all hosts, because each one has its own disk. Recording then does not wait for NFS. Only the exchange does, and it runs in the background.

1. On every host, create the directory. This example needs the rights of an administrator:

   ```sh
   sudo install -d -m 700 -o "$USER" -g "$(id -gn)" "/data/$USER/trops"
   ```

2. Use this line instead of the one in step 1 above, and go on with steps 2 and 3:

   ```sh
   export TROPS_DIR="/data/$USER/trops"
   ```

- **Check that the disk belongs to the host:** `df -h /data` must not show a file server. Otherwise the hosts share the directory again.
- **Do not use a place that is cleaned up,** such as `/tmp`, or that is lost when the host is installed again.
- **Records that were not sent yet are only on this disk.** Run `trops sync` before you remove a host.
- **If the host already has a directory in the shared home,** move it instead of creating a new one, because its name is taken in the shared repository. Run `trops off` in the shells of the host and leave the AI tools that trops records. Then, for `host1`, if `/data/$USER/trops` does not exist yet:

  ```sh
  mv ~/.local/share/trops/host1 "/data/$USER/trops"
  ```

### If you have used trops there before

The directory `~/.local/share/trops` becomes that of one host. No record is lost. Run `trops off` in all shells on all hosts first, and leave the AI tools that trops records. Then find out the name to use:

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

## Use it

Nothing has to be done by hand:

- `trops log` first fetches the records of the other hosts. It waits at most 2 seconds for them.
- After commands, new records are sent in the background, at most once in 5 minutes, or in 5 seconds if the shared repository is a folder.

To do it now:

```sh
trops sync      # send the new records of this host, and fetch those of the others
trops status    # when the last sync was, and how many records wait to be sent
```

Then look up the work of all hosts, for example by a tag:

```sh
trops log --tag 'app#12'          # from every host, in one table
trops log --host host2 --since 1d
trops show r9t4c2vb-2             # with the diffs, also from another host
trops tag --id r9t4c2vb-2 'app#12'  # tag work of another host; needs trops on
```

- `Received: 0 records` often means that a sync in the background was faster. The lines below it say how many records of each host are already here.
- All hosts should use the same version of trops.
- It is safe to stop a sync and run it again, and to work in other shells meanwhile.
- If there is no network, nothing is lost. The records are sent with the next sync that works.
- Before you shut down a host, run `trops sync` to send the last records at once. Otherwise they are sent the next time that you use trops there.
- A sync in the background cannot ask for a password. Use an SSH key with an agent, or a credential helper of Git.
- To sync only by hand, set `automatic = false` below `[sync]` in `config.toml`.
- Everyone who can read the repository can read the records of every host. Once sent, a secret is hard to remove. See [Secrets](design/secrets.md) for what trops leaves out.

How it works is described in [the design](design/sharing.md#how-trops-sync-works).
