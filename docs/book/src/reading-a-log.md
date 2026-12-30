# Reading a log by hand

Each session has one log file. Each line in it is one record, written as a JSON object. This makes a log easy to read with [`jq`](https://jqlang.org/), even without trops.

The repository has a sample to try, `docs/examples/k7m2q9x4.jsonl`. It holds one short session: someone edits `/etc/hosts`, runs a tool and keeps its output, and then tags the whole session.

## List the commands

Run this from the top of the repository:

```sh
jq -r 'select(.kind == "command") | [.time, .command] | @tsv' docs/examples/k7m2q9x4.jsonl
```

It prints:

```text
2026-12-24T01:02:03Z	sudo vim /etc/hosts
2026-12-24T01:03:10Z	some-tool --password [masked] status
```

The password was masked before the record was written.

Newer records have milliseconds in the time, such as `2026-12-24T01:02:03.456Z`. The function `fromdate` of `jq` does not accept them, so cut them off first: `.time | sub("\\.[0-9]+Z$"; "Z") | fromdate`.

## List the changed files

```sh
jq -r 'select(.kind == "file") | [.change, .path, .after.owner, .after.mode] | @tsv' docs/examples/k7m2q9x4.jsonl
```

It prints:

```text
modified	/etc/hosts	root	0644
```

## The whole sample

Content IDs are shortened in this sample. Real records hold the full Git blob ID.

```json
{{#include ../../examples/k7m2q9x4.jsonl}}
```
