# Keeping secrets out of the records (Decided)

Records spread to every host and are hard to remove from Git history, so secrets are dealt with before anything is written.

- **Command lines:** masked by the same rules as captured output. This matters most here, because every command is recorded automatically.
- **Files:** recorded content is never altered, because masking would make the diffs wrong. Instead, files such as private keys and `/etc/shadow` are left out by default. See [the full list](log-format.md#files-left-out-by-default).

Neither rule is complete. Masking can miss a secret, and a secret inside an ordinary configuration file is still recorded.
