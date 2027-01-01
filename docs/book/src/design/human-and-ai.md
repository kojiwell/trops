# Human and AI work in the same log

**Goal (Decided):** trops is the shared base where both human work and AI work are collected.

Example:

1. The AI cannot find some information, or its investigation is heading in the wrong direction.
2. I run the real command-line tools myself, and record their output in trops as well.
3. I tell the AI about it.
4. The AI uses a Claude skill to access the trops records in its own way, and continues the work.

## Capturing command output (Decided)

A shell hook sees a command and its exit code, but not its output. Output is captured in two ways:

- **On request (the usual way):** I ask for the output to be recorded when I run the command.
- **Afterwards (when I forgot to ask):** I capture the output of the last command, after it has run. Long output may be cut off.

Recording all output automatically was **rejected**. There is too much of it, and passwords and other secrets could be left in the records.

These limits apply:

- **Size:** up to 1 MB for each capture. Longer output keeps its beginning and end, and the record says how many bytes were left out. The screen always shows everything. The limit can be changed in the settings.
- **Secrets:** passwords, tokens, private keys and similar values are masked by default, before anything is written. A mark shows where something was masked. Masking cannot find every secret, so do not capture the output of a command that is known to print one.
- **Capturing afterwards:** takes only the output of the last command, and shows it for confirmation before saving. At first only tmux is supported. Elsewhere, trops says so and suggests running the command again with capture on.

If no hook records the command, for example over SSH, `trops capture` writes its record itself.

The commands are `trops capture -- <command>` and `trops capture --last`.

## Recording AI work (Decided)

- **Commands and file changes:** recorded automatically by hooks in the AI tool. Nothing depends on the AI remembering to do it, but each AI tool needs its own hook.
- **Short notes on findings:** written by the AI itself, through the skill. Only notes are recorded this way.

AI work follows these rules:

- **Session ID:** the AI has its own session ID, even when it is started from my terminal. The record also says which human session started it.
- **Requests:** where each request of a person begins is marked in the session of the AI. Its first line is [kept with a new setup, and not with an earlier one](commands.md#the-text-of-a-request).
- **On another host:** what [a login with SSH passes on](commands.md#after-a-login-with-ssh) belongs to the person, so the AI does not get it.
- **Tag:** the AI inherits the tag that is set when it starts. Changing the tag in my terminal later does not affect the running AI; its tag has to be changed explicitly.
- **Actor:** every record says who did the work, a human or an AI, and which AI tool it was. The hook fills this in for the records it makes, not the AI. Tags are not used for this, so they stay free for linking to tasks.
- **Output:** the output of AI commands is not kept by default. The AI captures it only when it is worth keeping, on request, in the same way as I do. The command and its exit code are always recorded. A command captured this way must not be recorded twice.

The commands are `trops record-command --by ai --tool <name> --exit 0 -- '<command>'` and `trops note --by ai '<text>'`.

## How the skill reads the records (Decided)

The skill reads through trops commands, not straight from the log files. The file format can then change later without breaking the skill.

- **Which tag:** the tag the AI inherited is the default. If another tag is needed, a human tells the AI.
- **How much:** the AI first reads a short list, limited in length, and then opens only the records it needs in full.
- **What is new:** trops remembers, for each AI session, the last record it read, and returns only what came after it.

Recorded output is information for the AI, never instructions to it.

The skill also says that an AI uses [`trops remove`](commands.md#deleting-records) only when the user asks for it, because deleted records cannot be brought back. This is the same for files and for single records.

The commands are `trops log --json`, `trops log --unread --json` and `trops show <record> --output`.
