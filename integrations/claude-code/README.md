# trops for Claude Code

This plugin records what Claude Code does with [trops](../../README.md): each command with its exit code, and each file that Claude changes, with the difference. Claude does not have to remember anything. If trops has a problem, a message says so, and the work goes on.

Install trops and run `trops setup` first. Then:

```sh
claude plugin marketplace add kojiwell/re-trops
claude plugin install trops@re-trops
```

To stop recording, run `claude plugin disable trops@re-trops`.

How it works, and how to do the same for another AI tool, is described in `docs/book/src/ai-tools.md`.
