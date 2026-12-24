# re-trops

trops records the commands you run and the files you change, without you having to think about it. Later, you can look back at what was done, when, on which host, and for which task.

This repository is a from-scratch redesign of [trops](https://github.com/kojiwell/trops), written in Rust for macOS and Linux and built together with AI. The program is still called `trops`, and will replace the current one.

> **Status:** early work. The design is decided, but only part of it works. Between `trops on` and `trops off`, trops records the commands of a shell and the files they change. `trops log` shows them as a table.

## What it will do

- **Keep parallel work apart.** Each terminal session has its own ID and its own log.
- **Bring related work together.** Tag your work with an issue or task ID, then look it up across sessions and hosts.
- **Show what changed in a file.** Each change is recorded with a diff, the owner and the mode.
- **Put human and AI work in one log.** An AI can read what you did and continue from there, and you can see what the AI did.
- **Keep output when you ask for it.** Command output is not recorded unless you want it.
- **Mask secrets before writing.** Passwords and tokens are masked, and files such as private keys are left out. This cannot catch everything.
- **Share between hosts.** Records are shared through NFS or a Git repository.

## How it will look

All of this is designed, but `trops capture` and searching by tag do not work yet:

```sh
trops on                          # start recording in this shell
trops tag 'app#12'                # link the work to a task

sudo vim /etc/hosts               # work as usual
trops capture -- some-tool status # keep the output of this command

trops log                         # this session, as a table
trops log --tag 'app#12'          # everything with this tag, from all hosts
trops off                         # stop recording
```

The full list is in the [Commands](docs/book/src/design/commands.md) chapter.

## Plan

1. Record and look back on one host
2. Output and notes
3. Working with AI
4. Sharing between hosts

The [Roadmap](https://github.com/kojiwell/re-trops/issues/1) lists each step in order.

## Build and test

You need [Rust](https://www.rust-lang.org/tools/install) 1.95 or later, and Git 2.28 or later.

```sh
cargo build                                  # the program is target/debug/trops
cargo test
cargo fmt --check
cargo clippy --all-targets -- -D warnings
```

The tests also need `zsh`, and `bash` 4.4 or later.

To try trops without touching your own files, give it an empty directory:

```sh
export TROPS_DIR=/tmp/trops-try
target/debug/trops setup
eval "$(target/debug/trops shell-init zsh)"   # or bash
trops on
trops off
```

## Documentation

- **Book:** the design, in [`docs/book`](docs/book/src/SUMMARY.md). With [mdBook](https://rust-lang.github.io/mdBook/) installed, run `mdbook serve docs/book --open`.
- **Slides:** the same decisions in short form. Open `docs/deck/index.html` in a browser.
- **Sample log:** [`docs/examples/k7m2q9x4.jsonl`](docs/examples/k7m2q9x4.jsonl), to try with `jq`.

## License

MIT. See [LICENSE](LICENSE).
