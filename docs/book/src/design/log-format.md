# Log format and file layout (Decided)

## One log line

Each session has one log file. Each line is one record, written as a JSON object (JSON Lines). Lines are only added, never changed, with one exception: `trops remove` [deletes records](commands.md#deleting-records). It overwrites their lines with spaces. Of a `request`, it only overwrites the field `text`, so the line still marks where the request begins. So all other lines stay where they are, their numbers stay the same, and a program that has the log open can go on. An empty line of this kind still counts as one number, so the number of a deleted record is not used again. Whoever reads a log skips empty lines.

To look at a log by hand, use `jq`. See [Reading a log by hand](../reading-a-log.md).

Every record has these fields:

| Field | Meaning |
|---|---|
| `v` | format version |
| `id` | session ID and a number that goes up by one, such as `k7m2q9x4-2` |
| `time` | UTC, [with milliseconds](#the-time-of-a-record); shown in local time |
| `kind` | `session`, `command`, `file`, `output`, `note`, `tag` or `request` |
| `actor` | who did it: a human, or an AI and which tool |
| `tags` | the tags set at that moment |

Each kind adds its own fields. `of` points to another record, or to a whole session.

| Kind | Adds |
|---|---|
| `session` | host, workspace, user, and the parent session if there is one; after a login with SSH, also the session on the other host (`ssh_from`); always the first line |
| `command` | directory, command line, exit code, and the duration if it is known |
| `file` | path, change, and the content ID, owner, group and mode before and after; without a command, also the directory (`cwd`) if it is known |
| `output` | content ID, size, bytes left out, number of masked values |
| `note` | text |
| `tag` | tags added to an earlier record or session (`add`) or taken off (`remove`), and for a session the last record that this is about (`through`) |
| `request` | the first line of a request to an AI (`text`), if it is kept |

### Where a request to an AI begins

A record of the kind `request` is a mark: a person has sent a request to an AI tool. It is in the log of the AI's session, but its actor is the person. All records up to the next mark belong to this request.

```json
{"v":1,"id":"p3w8d5nh-12","time":"2026-12-24T01:20:00Z","kind":"request","actor":{"type":"human"},"tags":["app#12"],"text":"Fix the port"}
```

`text` is the first line of the request, and only there if [the settings](commands.md#the-text-of-a-request) say so. Versions up to 1.0.0-alpha.16 do not know this kind. They leave the mark out, and say that lines could not be read.

### The time of a record

```json
{"v":1,"id":"k7m2q9x4-8","time":"2026-12-24T01:08:03.456Z","kind":"note","actor":{"type":"human"},"tags":[],"text":"Works again."}
```

- **Between sessions,** the time says what came first. On different hosts, this is only as good as their clocks.
- **Within a session,** the number in the ID says it, also if the clock was changed. If two processes add a record at the same moment, the later number does not get an earlier time.
- **For the history of a file,** the versions tell which change came first if the times are the same. This is mostly the case for older records, which have whole seconds.
- **Zeros at the end are left out,** so there can be fewer digits, or none. Versions up to 1.0.0-alpha.14 record whole seconds. They can read records with milliseconds.
- **Tables show whole seconds.** The milliseconds are in the log and in `--json`.

### The fields of each kind

The `ssh_from` of a `session` record is the session that a login with SSH [came from](commands.md#after-a-login-with-ssh). It is on another host, and its log may not be here. A person works in both, so it is not the `parent`. The field is missing in all other sessions. Versions up to 1.0.0-alpha.9 can read records with the field and pass them on unchanged, but do not know it:

```json
{"v":1,"id":"m4t6r1zc-1","time":"2026-12-24T01:10:00Z","kind":"session","actor":{"type":"human"},"tags":["app#12"],"host":"host2","workspace":null,"user":"user1","parent":null,"ssh_from":"k7m2q9x4"}
```

The `change` of a `file` record is `created`, `modified` or `deleted`, or `added` for a file that was recorded with `trops add` for the first time. `added` with the same state before and after means that the user wants trops to [look at the file again](commands.md#files-that-change-all-the-time-decided).

The `cwd` of a `file` record is the directory that someone worked in when the file changed, as in a `command` record. It shows for which project an AI edited a file elsewhere:

```json
{"v":1,"id":"p3w8d5nh-4","time":"2026-12-24T01:09:00Z","kind":"file","actor":{"type":"ai","tool":"some-agent"},"tags":["app#12"],"cwd":"/home/user1/app","path":"/etc/hosts","change":"modified","before":{"blob":"b70d51e8","owner":"root","group":"root","mode":"0644"},"after":{"blob":"c2e94f03","owner":"root","group":"root","mode":"0644"}}
```

- **Only without `of`:** a file that a command changed has no `cwd`, because the command has one.
- **Where it comes from:** for `trops add` and `trops record-file`, it is the current directory. The hook of Claude Code uses the directory that the tool passes. If there was a call before the edit, the directory of that call counts.
- **It is optional:** if the directory is not known, the field is missing. This is also the case in records of versions up to 1.0.0-alpha.7. These versions can read records with the field, but do not show it.

A file that the command does not name can change while it runs. Such a record has the field `found`:

```json
{"v":1,"id":"k7m2q9x4-4","time":"2026-12-24T01:05:00Z","kind":"file","actor":{"type":"human"},"tags":["app#12"],"of":"k7m2q9x4-3","found":"during","path":"/etc/hosts","change":"modified","before":{"blob":"b70d51e8","owner":"root","group":"root","mode":"0644"},"after":{"blob":"c2e94f03","owner":"root","group":"root","mode":"0644"}}
```

- **`during`** means that the file changed [during the command](commands.md#recorded-files-that-a-line-does-not-name-decided). It does not say that the command did it.
- **Without `found`,** the command named the file.
- **The same change with two commands:** if both [ran at the same time](commands.md#commands-at-the-same-time-decided), each has a record of it. The second one has the `time`, `before` and `after` of the first one, so its `time` can be earlier than that of the records before it.
- Versions up to 1.0.0-alpha.20 ignore the field. A later version can have more values.

A `file` record has a `skipped` field when a content ID is missing:

| `skipped` | Why there is no content |
|---|---|
| `secret` | the file is on [the list of secret files](#files-left-out-by-default) |
| `unreadable` | the user was not allowed to read it |
| `too-large` | it is over 1 MB |
| `no-content` | it is below a directory [on the list](commands.md#recording-changes-without-the-content) of `trops no-content`, such as `/tmp` |
| `binary` | it is [a binary file](commands.md#binary-files), and the settings do not allow it |

A later version of trops can have more reasons. One that is not known is shown as it is. Versions up to 1.0.0-alpha.3 cannot do this: they leave out a line with `no-content` or `binary`, and say that it could not be read.

Example: a human session. Content IDs are shortened here; real records hold the full Git blob ID.

```json
{{#include ../../../examples/k7m2q9x4.jsonl}}
```

The last line tags the session afterwards. Earlier lines stay as they are; trops applies the tag when it reads them.

`through` is the last record that gets the tag. Later records of the session only have the tags in their own `tags`, so the session can go on to another task. Without `through`, the tag is for all records of the session. That is the case in older logs, and when the session is from another host.

If [several records are tagged at once](commands.md#tag-several-records-at-once), each one gets a `tag` record of its own.

A tag is taken off with another `tag` record:

```json
{"v":1,"id":"k7m2q9x4-7","time":"2026-12-24T01:08:00Z","kind":"tag","actor":{"type":"human"},"tags":[],"of":"k7m2q9x4","add":[],"remove":["app#12"],"cancels":["k7m2q9x4-6"],"through":"k7m2q9x4-6"}
```

- Records up to `through` lose the tag that is in their own `tags`.
- `cancels` lists the `tag` records that gave the tag before. They no longer give it, also not to later records. A `tag` record that is not listed is newer, so the tag was given again. The time is not used for this, because the clocks of two hosts can differ.
- `add` is always there. Versions up to 1.0.0-alpha.3 need it, and ignore `remove`: they can read the log, but still show the tag.

Example: an AI session started from it.

```json
{"v":1,"id":"p3w8d5nh-1","time":"2026-12-24T01:06:00Z","kind":"session","actor":{"type":"ai","tool":"some-agent"},"tags":["app#12"],"host":"host1","workspace":null,"user":"user1","parent":"k7m2q9x4"}
{"v":1,"id":"p3w8d5nh-2","time":"2026-12-24T01:06:30Z","kind":"command","actor":{"type":"ai","tool":"some-agent"},"tags":["app#12"],"cwd":"/home/user1/app","command":"make test","exit":0,"ms":9300}
{"v":1,"id":"p3w8d5nh-3","time":"2026-12-24T01:07:00Z","kind":"note","actor":{"type":"ai","tool":"some-agent"},"tags":["app#12"],"text":"Tests pass. The cause was the name lookup."}
```

## Directories

The shared branch, which every host receives:

```text
host1/
├── root.json                      # host, OS user and workspace that own this root
├── files/etc/hosts                # latest recorded copy; older ones are in Git history
├── logs/2026-12/k7m2q9x4.jsonl    # one file per session
└── output/2026-12/k7m2q9x4-5.txt  # one file per captured output
host1+work/
└── ...                            # same layout, for the workspace "work"
host2/
└── ...
```

The trops directory of one user on one host:

```text
$TROPS_DIR/
├── config.toml      # settings
├── live/            # logs being written
├── repo/            # clone of the shared branch; only the own roots are checked out
├── state/read/      # how far each AI session has read
├── state/tools/  # which session belongs to a session of an AI tool
├── state/started-from/ # which sessions each one was started from, if they are on this host
├── state/plugin-antigravity.json # the plugin for Antigravity that was in use last
├── state/antigravity-notice.json # the last error or message from a hook of Antigravity
├── state/requests/ # per-session random salt and salted hash of the last Antigravity request
├── state/tags/      # the tags that are set in each session
├── state/before/    # files as they were before the command that is running
├── state/output/ # captured output of the command that is running
├── state/shells/ # the process of the shell that records each session
├── state/captured/ # which commands trops capture has recorded itself
├── state/removed.json # files and directories that are not recorded any more
├── state/not-recorded/ # which commands changed such files; only their IDs and the paths
├── state/recorded-files/ # the last recorded state of each file; can be rebuilt at any time
├── state/deleted.json # what trops remove has deleted, if the records are shared
├── state/no-content.json # directories whose changes are recorded without the content
├── state/content-kept.json # default ones of these that the user has taken off
├── state/sync.json  # how the last sync ended
├── state/allowed.json # where the records may be sent
├── state/suspended/ # files of commands that were stopped with Ctrl-Z
└── index.db         # search index; can be rebuilt at any time
```

- `$TROPS_DIR` is `~/.local/share/trops/<host>` if it is not set, with [a few exceptions](sharing.md#hosts-with-the-same-home-directory-decided). `trops setup` creates it, and only its user can enter it.
- `trops setup` refuses a directory that holds other files, such as those of the older trops, and one that belongs to another user.
- `config.toml` keeps the name of the host, so the root stays the same when the host name changes later.
- `root.json` is one line, such as `{"host":"host1","user":"user1","workspace":null}`. It is committed at setup.
- Commits are made in the name of the OS user on the host, such as `user1@host1`. The name and email address in the user's own Git settings are not used.
- Host and workspace names can have letters, digits, `-`, `_` and `.`. The domain of the host is left out.
- All files that one command changed are committed together: first as they were before it, then as they are after it. The second commit has [the tags](commands.md#tags-and-the-issues-of-a-git-server-decided) in its message. The content is stored exactly as it is, without changing line ends.
- Git does not tidy up the repository by itself, because this lost commits when it ran at the same time as the next commit.
- Kept output is committed when it is recorded, and the logs at the next sync. If `trops remove` deletes an output, its file goes too.
- A deleted file is removed from `files/`. Its versions stay in the history, unless [`trops remove`](commands.md#deleting-records) deletes its records.
- In `files/`, a directory called `.git` is written as `_git`, because Git does not accept that name inside a repository.
- In `state/removed.json`, a directory ends with `/`, and an entry that starts with `!` is recorded although it is below such a directory. Earlier versions ignore both kinds.
- In `state/not-recorded/`, each session has a file with lines such as `{"of":"k7m2q9x4-5","path":"/home/user1/notes.txt"}`. `trops show` [reads it](commands.md#looking-at-one-record-or-one-file). Like everything in `state/`, it stays on this host and is never sent.
- Logs are written in `live/` and copied into `repo/` at sync, because Git refuses to rebase while a log in the clone is being changed.
- Logs and output are grouped by month, by the start of the session. Nothing is deleted automatically.

### The list of recorded files

Reading all logs takes too long before each command. So the newest recorded state of each file is also in `state/recorded-files/host1.json`, with one such list for each workspace. It is [for finding the changes that a script makes](commands.md#recorded-files-that-a-line-does-not-name-decided).

- **What is in it:** the path, the record and its time, the owner, the group, the mode and the content ID, or why there is none. Once trops has compared a file with its record, also its size, times and inode, and whether it is on a network disk, so that trops does not have to find out again.
- **Files that are different from their record:** what was found is remembered too, and `state/recorded-files/copies/` has the content, for the version before the next change. It is private to the user. A copy that is not needed any more is deleted after a day.
- **Which files:** those of this host, user and workspace, up to 1,000, the ones that were recorded last. Files that were deleted, taken out with `trops remove`, or last recorded without content because of `trops no-content` are left out.
- **Recording does not write to it.** Whoever reads the list first reads what was added to the logs since then, and keeps the result. So a problem with the list never stops a record, and records of older versions are found too.
- **It is not trusted:** the list remembers how far each log was read. If a log did something else than grow, or if something was removed or the settings changed, it is made again from all logs.
- **Quiet logs:** one that nobody has written to for a day is looked at every 10 minutes, and by its own session each time.
- **`trops remove` deletes it with the copies,** before it deletes anything else. While it works, nobody else can write the list.

## Remembering what an AI session has read

Remembering only a time would miss records: work from another host can arrive after a sync with an older time. Instead, trops keeps the last record number read **for each tag and each log**, and what was left out of a list that was cut short.

`state/read/p3w8d5nh.json`:

```json
{"app#12": {"read": {"k7m2q9x4": 6, "r9t4c2vb": 14}, "rest": ["r9t4c2vb-13"]}}
```

- In a known log, records with a higher number are new.
- In a log that is not listed, every record with the tag is new. This covers logs that arrive late.
- When a tag is added afterwards, the records it points to also count as new.
- When output or a file is added to a command that was read before, the command counts as new.
- If a list is cut short, trops says so, and the unread rest is returned next time.
- This file is local and is not synced, because an AI session runs on one host.

## Files left out by default

| Group | Files |
|---|---|
| System passwords | `/etc/shadow`, `/etc/gshadow`, their backups ending in `-`, `/etc/master.passwd`, `/etc/security/opasswd` |
| SSH | `/etc/ssh/ssh_host_*_key`, and everything in `~/.ssh/` except `config`, `known_hosts`, `authorized_keys` and `*.pub` |
| Keys and key stores | `*.key`, `*.pem`, `*.p12`, `*.pfx`, `*.jks`, `*.kdbx`, `*.keytab`, `/etc/ssl/private/`, `/etc/pki/tls/private/`, `~/.gnupg/` |
| Archives | `*.tgz`, `*.tar.gz`, `*.zip`, because trops does not look for secrets in them |
| Saved logins | `~/.netrc`, `~/.pgpass`, `~/.my.cnf`, `~/.git-credentials`, `.env`, `.env.*`, and the login files of cloud and container tools |
| History and trops itself | shell history files, `$TROPS_DIR` |
| By content | any file that contains a private key header, whatever its name |

- `~/` stands for the home directory of any user, because `sudo` can change the files of others.
- The login files of cloud and container tools are `~/.aws/credentials` and the caches below `~/.aws/`, `~/.azure/`, `~/.config/gcloud/`, `~/.config/rclone/rclone.conf`, `~/.terraform.d/credentials.tfrc.json`, `~/.docker/config.json`, `~/.config/containers/auth.json`, `~/.config/helm/registry/config.json`, `~/.kube/config` and `/etc/kubernetes/*.conf`.
- Symbolic links are followed first, so a link cannot get around the list. A link is also left out when its own name is on the list.
- Settings can add files to the list, or allow one that is on it. For example, `*.pem` also covers public certificates.
- When a listed file changes, trops records the path, owner and mode, but no content and no content ID. The record says `"skipped":"secret"`.

### Changing the list

The settings in `config.toml` can hold two lists of patterns:

```toml
[secret_files]
add = ["*.secret", "/srv/vault/", "~/logins.txt"]
allow = ["*.pem"]
```

| Pattern | Covers |
|---|---|
| `*.secret` | files with this name in any directory |
| `/srv/vault/` | everything below this directory |
| `~/logins.txt` | one file in your own home directory |

- If both lists cover a file, `allow` wins.
- A file with a private key header is still left out when a pattern such as `*.pem` allows it. To record it anyway, allow it by its full path.
