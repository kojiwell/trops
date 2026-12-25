# Sharing records between hosts

Each host keeps its own records. With `trops sync`, the hosts exchange them through one Git repository that all of them can reach.

## Set it up

1. Create an empty repository that is only for trops. **It must be private:** the records hold your command lines and the content of the files that you edit.
2. On every host, run:

   ```sh
   trops setup --remote git@host9:records.git
   trops sync
   ```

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

- **The wrong directory:** `trops setup` and `trops status` warn if the directory was set up on another host. Without the line in step 1, all hosts would write to the same place, and their work would count as that of one host.
- **If NFS does not answer,** a shell can wait at a command until NFS is back, because trops writes its records there. Nothing is lost. The other hosts get the records soon after NFS is back.
- **To avoid this wait on one host,** keep its trops directory on its own disk. Set `TROPS_DIR` to a place there that is not cleaned up, such as `/data/user1/trops`, and use the same shared repository. Only the exchange then waits for NFS, and it runs in the background. If the host already has a directory in the shared home, run `trops off` in its shells and move that one, because its name is taken in the shared repository:

  ```sh
  mv ~/.local/share/trops/host1 /data/user1/trops
  ```

- **An older `config.toml`** can have the line `seconds = 300`. Remove it to send after 5 seconds.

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

Then go on with step 1 above. If other hosts have used the directory too, their earlier work stays under the name `host1`.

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
