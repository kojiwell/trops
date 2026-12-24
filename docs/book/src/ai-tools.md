# Recording an AI tool

An AI tool can call a program of your choice before and after each step. These calls are named hooks. With them, trops records the work of the AI, and the AI does not have to remember it.

## Claude Code

The hooks are ready-made. Install trops and run `trops setup` first, and then:

```sh
claude plugin marketplace add kojiwell/re-trops
claude plugin install trops@re-trops
```

Start Claude Code again. To see what it did:

```sh
trops log --by ai
```

- **Commands** are recorded with their exit code, and with the files that they changed.
- **Edits** that Claude makes without a command are recorded with their difference.
- **Session:** each session of Claude Code gets a trops session. If you start it in a shell where trops is on, it gets the tags and the workspace of that shell. Otherwise it is recorded without tags.
- **Problems:** trops never stops Claude Code. You see a message if something could not be recorded.

To turn it off, and on again:

```sh
claude plugin disable trops@re-trops
claude plugin enable trops@re-trops
```

`claude plugin uninstall trops@re-trops` removes it. The records stay.

### Limits

- A command in the background is recorded when it starts, with the exit code 0. Files that it changes later are not found.
- If Claude Code does not say the exit code of a failed command, trops records 1, or 130 if it was interrupted.
- Files that a script changes are not found, as in your own shell.

## Another AI tool

Any tool works if it can run a program at these moments:

| When | What to run |
|---|---|
| before a command | `trops record-command --before … -- '<command>'` |
| after a command | `trops record-command … --exit <code> -- '<command>'` |
| before an edit | `trops record-file --before … <file>` |
| after an edit | `trops record-file … <file>` |

`…` stands for `--by ai --tool <name> --tool-session <id>`. The name is your choice, and the ID is the one that the tool itself uses for its session. trops then keeps everything with this ID in one session.

- **If there are no calls before,** leave them out. Commands are then recorded without their files, and an edit is compared with the version that was last recorded.
- **If the tool gives no ID,** leave out `--tool-session`. Everything below one shell then goes to one session, so trops has to be on in that shell.
- **Never let trops stop the tool.** Some tools do not go on when a hook fails. End the hook with `|| true`.
- **Secrets:** give the command through the input instead of an argument, so that other users of the host cannot see it: `printf '%s' "$command" | trops record-command …`.
- **For `trops note` and `trops log` in the commands of the AI,** set `TROPS_SESSION` in its environment to what this prints: `trops on --by ai --tool <name> --tool-session <id> --print-session`.
