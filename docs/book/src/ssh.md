# Going on with a tag on another host

You work on a tag, and log in to another host with SSH. trops can turn itself on there, with the same tags:

```text
$ trops on
trops is on. Session: k7m2q9x4
$ trops tag 'app#12'
Tags: app#12
$ ssh host2
trops is on after this login with SSH. Session: p3w8d5nh, tags: app#12
```

## Setup

1. On the other host, install trops, run `trops setup`, and add the line for your shell to `~/.zshrc` or `~/.bashrc`, as on the first one.
2. On the host that you log in from, add this to `~/.ssh/config`:

   ```text
   Host *
     SendEnv LC_TROPS
   ```

3. If this terminal was opened before you updated trops, open a new one. If trops is on, run `trops off` and `trops on`. trops looks at this file only when it is turned on, so a change counts from the next `trops on`.

That is all. trops has no setting of its own for this. If the line is there, it keeps the session and its tags in the variable `LC_TROPS`. SSH passes that on, and trops on the other host reads it. Without the line, the variable does not exist.

**If nothing happens,** look at the line `SSH` of `trops status` on the first host. It says what is missing there. If it says that a login turns trops on, the SSH server may not accept the variable. Many accept all names that start with `LC_`. For the others, an administrator has to add this to `/etc/ssh/sshd_config` and reload the server:

```text
AcceptEnv LC_TROPS
```

To see what arrives, run `ssh host2 'echo $LC_TROPS'` while trops is on. If it is empty, look at `echo $LC_TROPS` here first.

The line has to name `LC_TROPS` itself, in your own `~/.ssh/config` or in a file that it includes. The setting of your system does not count: on macOS, Debian and Ubuntu, for example, `/etc/ssh/ssh_config` has `SendEnv LANG LC_*`. You did not choose that, so trops sets nothing because of it.

## Seeing both together

The session on the other host is a new one, and it knows where it came from. If the hosts [share their records](sharing-records.md), one command shows the work of both, on either of them:

```sh
trops log                             # without a tag: this session, and all that is connected to it
trops log --ssh                       # the same, also when a tag is set
trops log --ssh --session p3w8d5nh    # the same for another session
```

This includes the work of AI tools that were started from one of these shells. `trops log --this-session` shows only the session of this shell.

`trops show` and `trops status` name the session that the login came from.

## Only for some hosts

trops looks for the line, but not for which hosts it is. So the variable exists as soon as the line is anywhere in the file, and SSH decides who gets it. Look at what your system does:

```sh
ssh -G host3 | grep -i '^sendenv'
```

- **If `LC_*` is not in the list,** `Host host2` instead of `Host *` is enough. The other hosts get nothing.
- **If `LC_*` is in the list,** as on macOS, Debian and Ubuntu, all other hosts get the variable too. `SendEnv -LC_TROPS` does not help, because it cannot take a name out of `LC_*`. Overwrite the value for the others:

  ```text
  Host host2
    SendEnv LC_TROPS

  Host * !host2
    SetEnv LC_TROPS=
  ```

  trops is then not turned on there. **But SSH still sends the value to these servers,** and the empty one after it. Shells and programs there do not see it, but the server itself could log it.

If the other servers must not receive the value at all, an administrator has to take `LC_*` out of `/etc/ssh/ssh_config`. For a single login, `env -u LC_TROPS ssh host3` sends nothing.

`SetEnv` needs OpenSSH 7.8 or later. SSH uses only the first `SetEnv` line that fits a host, so put all variables for it in one line.

## What to know

- **The tags are those of the moment when you log in.** If you change them later, the other host does not notice. Run `trops tag` there too.
- **If trops is off here,** nothing is passed on. After `trops off` on the other host, it stays off until the next login.
- **Only a login is recorded.** `ssh host2 some-command`, `scp`, `sftp` and `rsync` start no session, and print nothing more than before. For the files that Claude Code changes in this way, [its plugin has a way to record them](ai-tools.md#when-claude-changes-files-on-another-host).
- **The workspace is not passed on.** The records on the other host go to the ones without a workspace. To use a workspace, run `trops off` and `trops on <workspace>` there.
- **tmux on the other host:** trops is on in the shell of the login, and not in the windows of tmux. This is the same for a tmux that already runs and for a new one. Run `trops on` in a window to record it.
- **To a third host:** it works in the same way if the line is also in `~/.ssh/config` on the second one. The third host then gets the session of the second one. Without the line, the second host only takes the tags, and passes nothing on.
- **`trops on` in the startup file** can stay. It has nothing to do after such a login.
- **The line of trops in the startup file** should come after the lines that set `PROMPT_COMMAND` or `HISTCONTROL`, because trops is turned on in that place.

An AI that you start from your shell must not look like you on the other host. For Claude Code, the plugin takes the variable away from its commands. If Claude Code was already running when the plugin was turned on, this works only after its next start. [Other AI tools](ai-tools.md#another-ai-tool) have to do it themselves.

[Commands](design/commands.md#after-a-login-with-ssh) describes how this works.
