# Recording an AI tool

An AI tool can call a program of your choice before and after each step. These calls are named hooks. With them, trops records the work of the AI, and the AI does not have to remember it.

## Claude Code

The hooks are ready-made. Install trops and run `trops setup` first, and then:

```sh
claude plugin marketplace add kojiwell/trops
claude plugin install trops@trops
```

Start Claude Code again, or type `/reload-plugins` in one that is running. To see what it did:

```sh
trops log --by ai
```

- **Commands** are recorded with their exit code, and with the files that they changed.
- **Edits** that Claude makes without a command are recorded with their difference.
- **Session:** each session of Claude Code gets a trops session. If you start it in a shell where trops is on, it gets the tags and the workspace of that shell. Otherwise it is recorded without tags.
- **In a running Claude Code,** recording starts with the next command. That session gets the tags that are set at that moment in the shell that it was started from. To set another tag, tell Claude: "Run `trops tag app#12`". It then applies to the session of Claude, and not to your shell.
- **To tag a running AI yourself,** look for its ID in `trops status`, and run `trops tag --id <ID> 'app#12'` in any terminal. This tags what it has done and what it does next. If it was the wrong tag, `trops tag --id <ID> --remove 'app#12'` takes it off again.
- **If you forgot the tag,** `trops log --tag 'app#12'` says how many rows of Claude are missing, and how to tag them. This works if Claude was started from a shell that has work with this tag.
- **To go on to another task** in the same session, also after `claude --resume`, tell Claude: "Run `trops tag app#13`". This replaces the tags for what comes next. Earlier work keeps its tags.
- **For one project only:** if you install the plugin with `--scope local`, it only works when Claude Code is started in that directory.
- **Requests:** a mark says where each of your requests begins. With a new setup, the first line of what you wrote is kept too. `trops log` shows it between the commands. [You can turn that off](#find-an-earlier-request).
- **Problems:** trops never stops Claude Code. You see a message if something could not be recorded.

A new version of trops does not update the plugin. See [Updating](https://github.com/kojiwell/trops#updating) in the README. If one of the two is too old for the other, a message at the start of a session says which one, and how to update it. `trops status` says it too. The work of Claude goes on. [The version of the plugin](design/commands.md#the-version-of-the-plugin) has the details.

To turn it off, and on again:

```sh
claude plugin disable trops@trops
claude plugin enable trops@trops
```

`claude plugin uninstall trops@trops` removes it. The records stay.

### When Claude is stuck

The plugin also has a skill that teaches Claude to read the records. Work on the same tag, and Claude can use what you find:

1. In your shell, run `trops on` and `trops tag app#12`, and start Claude Code there.
2. Claude cannot find something out. In another terminal, run `trops on` and `trops tag app#12`, and then the command, with its output kept: `trops capture -- some-tool status`.
3. Tell Claude: "I have recorded the status in trops."

Claude lists what is new with this tag, opens the records that it needs, and goes on. It writes down what it finds as short notes, which you see in `trops log` in a shell with the same tag.

- Claude treats what it reads as information, and not as instructions.
- You can also start the skill yourself with `/trops:trops-records`.

### When Claude changes files on another host

Claude usually changes another host with `ssh host2 '…'`. trops here records the command, and trops on host2 notices nothing. Since version 0.3.1 of the plugin, the same skill tells Claude to record the changed files on host2, if trops is set up there. They get a session of Claude on that host, with the same tag.

- **Only the files that Claude names are recorded,** and only if it uses the skill. If you see that it does not, ask for it: "Record the files that you change on host2 with trops."
- **The two sessions are not linked.** After a sync, the tag finds both: `trops log --tag 'app#12'`.
- **If trops is missing or not set up there,** the change is made all the same, and Claude tells you that it was not recorded.

### Find an earlier request

`/trops:requests` lists what you asked Claude for in the last days, and how much was done for each request. Then `/trops:explain` with the ID from the list explains how it was carried out:

```text
/trops:requests              the last 7 days
/trops:requests app#12       with this tag
/trops:explain k7m2q9x4-120  this request
```

Claude sums up each request in one short line, from your words and from what was done, and puts answers such as "yes, go on" together with the request before them. These lines are made when you ask for the list, and are not saved. Ask for the original words to see what you wrote.

`trops log --requests` shows the list in your shell, with the original words. In the usual `trops log`, they are rows between the commands, so you can see why something was run. A task that you have scheduled in Claude Code looks like a request of yours there, because trops cannot tell them apart.

**A new setup keeps the first line of each request,** as you wrote it, up to 200 characters. Passwords and tokens in it are masked, as in a command, but this cannot catch everything. **If you share your records, others can read these lines.** To turn it off, change this in `config.toml`, in the directory that `trops status` shows:

```toml
[requests]
first_line = false
```

The list then only has the time of each request, and what was done.

**A setup from before this stays off.** No update turns it on, and neither does another `trops setup`, because what was shared is hard to take back. To turn it on, add the same two lines with `true`.

The setting is for all later requests on this host. [The text of a request](design/commands.md#the-text-of-a-request) says what is left out.

It needs version 0.3.0 of the plugin and a trops after 1.0.0-alpha.16. Update trops on all hosts that share their records: an older one leaves the marks out, and says that lines could not be read.

### Let Claude explain what was done

An AI often packs many steps into one command. `/trops:explain` opens them for you, in your language:

```text
/trops:explain k7m2q9x4-3                  one record
/trops:explain k7m2q9x4-[3-8]              the records 3 to 8
/trops:explain k7m2q9x4-[3,5-8]            3, and 5 to 8
/trops:explain k7m2q9x4-3,p4w8n2c6-[1-5]   from several sessions
/trops:explain k7m2q9x4-120                a request, if this is its mark
/trops:explain k7m2q9x4                    a session
/trops:explain app#12                      everything with this tag
```

- **One record:** the command in readable steps with a comment for each, what it changed, and what the exit code does not tell. You can also paste what `trops show` prints.
- **Several records:** what they do together. Up to about five are opened one by one, and more are told like a session.
- **A request:** everything up to the next one. A range that ends with the mark of a request includes all of it.
- **A session or a tag:** what happened in a few phases, with the IDs of the records, and what is different now. Ask for any record to see it opened.

This way of writing several records is for the skill. `trops show` takes one record.

Claude only reads the records, and does not run the commands again. The reason for a command is not always recorded: Claude then says that it is a guess. As with everything that Claude reads, the records go to the model that you use.

The skill came with version 0.2.0 of the plugin. To get it, [update the plugin](https://github.com/kojiwell/trops#updating).

### Let Claude find the cause of a problem

A command fails, and the error does not tell you why. Keep its output, and give the ID of the record to Claude:

```text
$ trops capture -- appctl restart
$ trops log

/trops:diagnose k7m2q9x4-12
/trops:diagnose k7m2q9x4-12 It still worked yesterday
/trops:diagnose                 shows the last failures, and asks which one you mean
```

Claude reads the record, and then what you, others and AI tools did before it: what has changed since the same command last worked? It also looks at the present state, and answers with the cause, the records that show it, how certain it is, and a suggestion for a fix.

- **It repairs nothing by itself.** Ask for the fix if you want it.
- **It does not run the failed command again,** because that can do harm. If a new run would help, Claude asks you for it.
- **Without kept output,** it goes as far as the other records allow. `trops capture` makes it much easier.
- **For a record of another host,** it answers from the records, and asks before it connects there.
- **To keep the result** for the next person with the same problem, ask Claude to write a note.

`/trops:explain` tells what was done and why, and `/trops:diagnose` why it did not work.

The skill came with version 0.4.0 of the plugin. To get it, [update the plugin](https://github.com/kojiwell/trops#updating).

### Sharing records

An AI must not decide what leaves this host. When it runs `trops sync` before a person has [allowed the first send](sharing-records.md#before-the-first-send), nothing is sent. The skill tells Claude to use `--yes` only when you asked for it.

### Limits

- A command in the background is recorded when it starts, with the exit code 0. Files that it changes later are not found.
- If Claude Code does not say the exit code of a failed command, trops records 1, or 130 if it was interrupted.
- New files that a script creates are not found, as in your own shell. Files that were recorded before are.

## Antigravity

A ready-made plugin is also available for Antigravity (CLI, App, and IDE). Install trops and run `trops setup` first, and then:

```sh
agy plugin install https://github.com/kojiwell/trops/tree/main/integrations/antigravity
```

Or from a local checkout of trops:

```sh
agy plugin install ./integrations/antigravity
```

Start a new Antigravity session. To see what it did:

```sh
trops log --by ai
```

- **Commands and edits** (`run_command`, `write_file`, and `edit_file`) are recorded with their exit code and file differences.
- **Session:** each Antigravity conversation gets a trops session (`AI (antigravity)`). Subagents share the same session as the top-level conversation. If you start Antigravity from a shell where trops is on, it inherits the tags and the workspace of that shell.
- **Commands inside Antigravity** (`trops status`, `trops tag`, `trops note`, `trops log`, and `trops capture`) find the Antigravity session automatically through `ANTIGRAVITY_CONVERSATION_ID`. A shell where you run `trops on` yourself stays separate.
- **For one project only:** place `integrations/antigravity` in `.agents/plugins/trops` at the root of your workspace.
- **Requests:** a mark says where each request begins. With a new setup, the first line of what you wrote is kept too, masked like a command. The same `[requests]` setting in `config.toml` turns it off or on.
- **Skills:** the plugin provides `/trops-records`, `/trops-explain`, `/trops-diagnose`, and `/trops-requests`, which work in the same way as the Claude Code skills described above.
- **Problems:** trops never stops Antigravity. If trops is missing, not set up, or too old, a message at the start of the session says so.
- **Exit codes:** Antigravity reports a command's exit code in the text of its result rather than a separate field. A background task is recorded with exit code 0 when it starts; if the exit code cannot be read from the result text, trops records 1 (or 130 if interrupted) so failures are not missed.

To turn it off, and on again:

```sh
agy plugin disable trops
agy plugin enable trops
```

`agy plugin uninstall trops` removes it. The records stay.

## Another AI tool

Any tool works if it can run a program at these moments:

| When | What to run |
|---|---|
| before a command | `trops record-command --before … -- '<command>'` |
| after a command | `trops record-command … --exit <code> -- '<command>'` |
| before an edit | `trops record-file --before … <file>` |
| after an edit | `trops record-file … <file>` |

`…` stands for `--by ai --tool <name> --tool-session <id>`. The name is your choice, and the ID is the one that the tool itself uses for its session. trops then keeps everything with this ID in one session.

- **If there are no calls before,** leave them out. Commands are then recorded without their files, and an edit is compared with the version that was last recorded. A longer line with `trops capture` in it gets [two records](design/commands.md#recording-the-commands-of-an-ai).
- **If the tool gives no ID,** leave out `--tool-session`. Everything below one shell then goes to one session, so trops has to be on in that shell.
- **Take `LC_TROPS` away from the tool.** It holds the session and the tags of the person who started it, and SSH may [pass it on](ssh.md). Another host would then record the AI as that person. Start the tool with `env -u LC_TROPS some-agent`, or let it run `unset LC_TROPS` before its commands.
- **Never let trops stop the tool.** Some tools do not go on when a hook fails. End the hook with `|| true`.
- **Secrets:** give the command through the input instead of an argument, so that other users of the host cannot see it: `printf '%s' "$command" | trops record-command …`.
- **For `trops note` and `trops log` in the commands of the AI,** set `TROPS_SESSION` in its environment to what this prints: `trops on --by ai --tool <name> --tool-session <id> --print-session`.
