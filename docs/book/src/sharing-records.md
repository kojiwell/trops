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

## Use it

Nothing has to be done by hand:

- `trops log` first fetches the records of the other hosts. It waits at most 2 seconds for them.
- After commands, new records are sent in the background, at most once in 5 minutes.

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
