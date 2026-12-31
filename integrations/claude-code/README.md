# trops for Claude Code

This plugin records what Claude Code does with [trops](../../README.md): each command with its exit code, and each file that Claude changes, with the difference. Claude does not have to remember anything. If trops has a problem, a message says so, and the work goes on.

It also has a skill, `trops-records`. With it, Claude reads what you and others have recorded, for example when it is stuck and you have run a command for it. The skill also tells Claude how to record the files that it changes [on another host](../../docs/book/src/ai-tools.md#when-claude-changes-files-on-another-host) with `ssh`.

Another skill explains recorded work to you: `/trops:explain` with the ID of a record or a session, a range such as `k7m2q9x4-[3-8]`, or a tag. It opens long commands into readable steps, and says what they changed.

`/trops:diagnose` with the ID of a failed command looks for the cause: in its output, and in what was changed before it. It suggests a fix, but changes nothing and does not run the command again.

`/trops:requests` lists what you asked Claude for. The plugin marks where each request begins. With a new setup of trops, the first line of what you wrote is kept too, masked like a command. [Find an earlier request](../../docs/book/src/ai-tools.md#find-an-earlier-request) says how to turn this off, or on for an earlier setup.

Install trops and run `trops setup` first. Then:

```sh
claude plugin marketplace add kojiwell/trops
claude plugin install trops@trops
```

If you share records between hosts, Claude does not allow the first send by itself. It uses `trops sync --yes` only when you ask for it.

With `--scope local` after `install`, the plugin only works when Claude Code is started in that directory.

To update the plugin, follow [Updating](../../README.md#updating). A new version of trops does not update it, but trops says so when it needs a newer plugin.

To stop recording, run `claude plugin disable trops@trops`.

How it works, and how to do the same for another AI tool, is described in `docs/book/src/ai-tools.md`.
