# Recording files inside an editor

trops finds the files that a command line names. `vim /etc/hosts` is therefore recorded with its difference, with any editor and without further setup.

A file that you open from inside the editor is not on the command line, so trops does not know about it. For this, the editor has to tell trops when it saves a file.

## Vim

Add one line to `~/.vimrc`, with the path of your copy of the re-trops repository:

```vim
source ~/re-trops/integrations/vim/trops.vim
```

From then on, each file that you save in a shell where trops is on is recorded:

```text
TIME      ID  COMMAND  FILES
10:02:03  2   (file)   /etc/some-tool.conf (modified, root:root 0644)
10:02:40  3   vim
```

- **Each time you save** is a change of its own. The file comes before the command, because that ends later.
- **A file that is named on the command line** is recorded once, with its command, when Vim ends.
- **Problems:** trops never stops Vim from saving. If a file could not be recorded, Vim shows a message once.
- **Delay:** saving takes about 160 ms longer. This was measured on a laptop from 2022 with a local disk.
- **To turn it off,** remove the line.

### Limits

- `sudo vim` runs with the setup of root, and it does not know your session. Name the file on the command line, or use `sudoedit`.
- In a shell that you start from one where trops is on, Vim records its files in the session of the first shell.
- `:w >> <file>` is not recorded.

## Other editors

Files that are opened from inside are not recorded, and nothing says so. Name them on the command line, or run `trops add <file>` before and after the edit.

An editor that can run a program before and after it saves a file can do the same as Vim:

```sh
trops record-file --before <file>
trops record-file <file>
```

Do this only if `TROPS_SESSION` is set.
