# Deleting records for good

A password in a command, a private note, a file that should not have been recorded: `trops remove` deletes it. This page says when it is really gone, and when a copy stays.

**In short:** before the records are sent to a shared repository, a deletion is complete. After that, it only takes them out of sight. If a password or a key was sent, change it.

## Delete a record

```sh
trops log                            # find its ID
trops remove --dry-run k7m2q9x4-12   # only show what would be deleted
trops remove k7m2q9x4-12             # show it, and delete it after a question
trops remove notes.txt               # all records of a file, with its content
```

| What you name | What is deleted |
|---|---|
| A command | The command, and its output if it was kept |
| An output | Only the output. `--dry-run` with the ID of the command shows its ID |
| A note | The note |
| A request to an AI | Its words. The mark stays, so `trops log --requests` still shows that there was one |
| A file or a directory | All of its records with the content, and it is not recorded any more |

A secret is often in more than one place. `trops remove` names some of them, but deletes only what you have named:

- **Files that the command changed** stay recorded, with their content. To delete them too: `trops remove <file>`.
- **Other records with the same text** stay. An example is the line `trops note '...'` that wrote a note.
- **The same secret in another command** is for you to find. Look through `trops log --all --small`, and remember kept output.

trops only knows its own records. The history of your shell, the text in your terminal, and what an AI tool keeps of a conversation are somewhere else.

## Before and after it was sent

trops keeps the records in a directory on this host. If you [share them](sharing-records.md), a sync sends them to a Git repository. This push is the moment that counts:

| | Deleted before the push | Deleted after the push |
|---|---|---|
| `trops log` and `trops show`, on every host | gone | gone, after the next sync of each host |
| The Git history on this host | gone | **stays** |
| The Git history of the shared repository | was never there | **stays** |
| The copies on other hosts | were never there | **stay** |

Without a shared repository, nothing is sent, so a deletion is always complete.

## A commit is not a push

trops stores the records with Git, and commits some of them at once:

| What | When it is committed on this host |
|---|---|
| The content of changed files, and kept output | When it is recorded |
| Commands, notes and requests | At the next sync |

A commit alone sends nothing. If a record was committed but not pushed, for example because the network was down, `trops remove` also takes it out of the commits. Nothing of it is left.

If a push was interrupted, nobody knows whether it has arrived. trops then says that the record was already sent, to be on the safe side. The next sync finds out, and cleans up completely if it was not.

## Why it can still be read after the push

A Git history only grows. After the push, trops adds a new commit that takes the record away:

```text
commit 1: Record the logs     <- still there, and has the password
commit 2: Delete records      <- from here on, it is gone
```

- **In daily use, it is gone.** Each host sees the newest state.
- **Whoever opens commit 1** can still read it. Everyone who can read the shared repository can do that.
- **There is no conflict** with the work of other hosts. The history goes forward as with any other record, and each host only writes to its own folder.

For the same reason, you can only delete the records of this host and of your own user. For those of another host, run `trops remove` there.

## Why trops does not rewrite the shared history

To take the record out of commit 1, someone would have to replace the history of the shared repository, and then every host would have to do the same with its copy. Until then, the hosts could not sync with each other. One copy that is forgotten, or a backup of the server, still has the secret. So a rewritten history would look safe without being safe.

trops does leave the record out when you [change to another repository or branch](sharing-records.md#use-another-branch-than-main): what you have deleted on this host is not sent there by this host.

## If a secret was sent

1. **Change the password or the key first.** From then on, the old one is worth nothing, wherever a copy is.
2. Delete the record with `trops remove`, so that nobody comes across it.
3. Run `trops sync`, and then `trops sync` on the other hosts, if it should be out of sight at once.

## Look at the records before they are sent

By default, new records are sent in the background, often soon after the command. Then there is hardly time to delete one. To decide yourself when they are sent:

```sh
trops setup --sync manual            # from now on, only trops sync sends records
```

Then look at what is new before each sync:

```sh
trops log --unsent                   # the records that the next sync sends
trops show k7m2q9x4-7 --output       # the kept output of one of them
trops remove k7m2q9x4-12             # delete what should not leave this host
trops sync                           # send the rest
```

- **`trops log --unsent` shows the records of this host that the shared repository does not have,** also small commands such as `ls`. It starts no sync. The lines below the table say how many records there are, which of them have kept output, and what has no row of its own, such as the start of a session.
- **For the files,** `trops sync --dry-run` lists every file whose content would be sent.
- **`trops status`** shows whether the sync is manual, and how many records wait.
- **The records of other hosts** also come only with `trops sync` then.
- **To go back:** `trops setup --sync automatic`. What is waiting is then sent soon.

trops also [masks known forms of passwords and tokens](design/secrets.md) before it writes anything. This cannot catch everything.

[The design](design/commands.md#deleting-records) has the details.
