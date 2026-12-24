# Sharing records between hosts

Each host keeps its own records. With `trops sync`, the hosts exchange them through one Git repository that all of them can reach.

> **Status:** the records can be exchanged. Looking up the work of another host with `trops log` does not work yet.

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

```sh
trops sync      # send the new records of this host, and fetch those of the others
trops status    # when the last sync was, and how many records wait to be sent
```

- It is safe to stop a sync and run it again, and to work in other shells meanwhile.
- If there is no network, nothing is lost. The records are sent with the next sync that works.
- Everyone who can read the repository can read the records of every host. Once sent, a secret is hard to remove. See [Secrets](design/secrets.md) for what trops leaves out.

How it works is described in [the design](design/sharing.md#how-trops-sync-works).
