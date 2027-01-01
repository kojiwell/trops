# trops for Antigravity

This plugin records what Antigravity does with [trops](../../README.md): each command with its exit code, and each file that Antigravity changes, with the difference. Antigravity does not have to remember anything. If trops has a problem, a message at the start of the session says so, and the work goes on.

It also comes with four skills:

- `/trops-records`: read what you and others have recorded, for example when Antigravity is stuck and you have run a command for it, and record files changed on another host with `ssh`.
- `/trops-explain`: explain recorded work — the ID of a record or a session, a range such as `k7m2q9x4-[3-8]`, or a tag — opening packed commands into readable steps.
- `/trops-diagnose`: find the cause of a failed command from its output and from what changed before it. It suggests a fix, changes nothing, and does not run the command again.
- `/trops-requests`: list what you asked for. The plugin marks where each request begins. With a new setup of trops, the first line of what you wrote is kept too, masked like a command.

Install trops and run `trops setup` first. Then install the plugin with the Antigravity CLI:

```sh
agy plugin install https://github.com/kojiwell/trops/tree/main/integrations/antigravity
```

Or from a local checkout of this repository:

```sh
agy plugin install ./integrations/antigravity
```

To use the plugin in one project only, copy or link `integrations/antigravity` into `.agents/plugins/trops` at the root of your workspace.

If you share records between hosts, Antigravity does not allow the first send by itself. It uses `trops sync --yes` only when you ask for it.

To stop recording, run `agy plugin disable trops` (and `agy plugin enable trops` to turn it back on, or `agy plugin uninstall trops` to remove it).

To update the plugin, run `agy plugin install` again and start a new Antigravity session. A new version of trops does not update the plugin, but trops says so when it needs a newer plugin.

How it works, and how to do the same for another AI tool, is described in [Recording an AI tool](../../docs/book/src/ai-tools.md).
