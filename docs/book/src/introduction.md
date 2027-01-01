# Introduction

trops keeps one log of what you and your AI agents do in the shell: the commands, and the files that change. Any of you can look back at the work, and go on from there.

trops is for sharing what you know with people and AI agents that you trust: to hand over work, to explain it, to work together, and to look back. It is just as much for you alone, to find out later what you did and why.

Your records stay on your host until you share them. trops sends nothing [before you allow it](sharing-records.md#before-the-first-send). When an AI agent reads your records, what it reads goes to the model that you use, and so usually to its provider.

It is not for audits, or for watching people and AI agents. The records are only as honest as those who make them, and everyone can change or delete their own. So do not use them as proof of what someone did or did not do.

This book describes trops for macOS and Linux, a from-scratch redesign of [trops-legacy](https://github.com/kojiwell/trops-legacy).

> **Status:** recording and looking back works on one host. Working with AI works too. Records can be shared between hosts through a Git repository, on a server or in a folder on NFS.

To install trops and try it, follow the [README](https://github.com/kojiwell/trops#install). The commands are described in [Commands](design/commands.md).
