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

   With `Host host2` instead of `Host *`, it is only for that host.

That is all. trops has no setting for this. It keeps the session and its tags in the variable `LC_TROPS`, SSH passes it on, and trops on the other host reads it.

**If nothing happens,** the SSH server may not accept the variable. Many accept all names that start with `LC_`. For the others, an administrator has to add this to `/etc/ssh/sshd_config` and reload the server:

```text
AcceptEnv LC_TROPS
```

To see what arrives, run `ssh host2 'echo $LC_TROPS'` while trops is on.

## If your system passes on all of `LC_*`

On some systems, such as Debian and Ubuntu, `/etc/ssh/ssh_config` already has `SendEnv LANG LC_*`. There, it works without the line above. This also means that every SSH server that you log in to while trops is on receives your tags and the session ID.

`SendEnv -LC_TROPS` in your own file does not help, because SSH reads the file of the system later. To pass nothing on, add this to `~/.ssh/config`:

```text
Host *
  SetEnv LC_TROPS=
```

`SetEnv` needs OpenSSH 7.8 or later.

## What to know

- **The tags are those of the moment when you log in.** If you change them later, the other host does not notice. Run `trops tag` there too.
- **If trops is off here,** nothing is passed on. After `trops off` on the other host, it stays off until the next login.
- **Only a login is recorded.** `ssh host2 some-command`, `scp`, `sftp` and `rsync` start no session, and print nothing more than before.
- **The workspace is not passed on.** The records on the other host go to the ones without a workspace. To use a workspace, run `trops off` and `trops on <workspace>` there.
- **tmux on the other host:** trops is on in the shell of the login, and not in the windows of tmux. This is the same for a tmux that already runs and for a new one. Run `trops on` in a window to record it.
- **To a third host:** it works in the same way if the line is also in `~/.ssh/config` on the second one. The third host then gets the session of the second one.
- **`trops on` in the startup file** can stay. It has nothing to do after such a login.
- **The line of trops in the startup file** should come after the lines that set `PROMPT_COMMAND` or `HISTCONTROL`, because trops is turned on in that place.

An AI that you start from your shell must not look like you on the other host. For Claude Code, the plugin takes the variable away from its commands. If Claude Code was already running when the plugin was turned on, this works only after its next start. [Other AI tools](ai-tools.md#another-ai-tool) have to do it themselves.

[Commands](design/commands.md#after-a-login-with-ssh) describes how this works.
