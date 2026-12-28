# Keeping secrets out of the records (Decided)

Records spread to every host and are hard to remove from Git history, so secrets are dealt with before anything is written.

- **Command lines:** masked by the same rules as captured output. This matters most here, because every command is recorded automatically.
- **Files:** recorded content is never altered, because masking would make the diffs wrong. Instead, files such as private keys and `/etc/shadow` are left out by default. See [the full list](log-format.md#files-left-out-by-default). For files that are not secret, but should not be copied, such as source code, there is [`trops no-content`](commands.md#recording-changes-without-the-content).
- **Archives:** `*.tgz`, `*.tar.gz` and `*.zip` are left out by default too, because trops does not look into them. The record shows that the file changed, but trops cannot restore what was in it.
- **Other binary files,** such as databases and compressed dumps, are recorded [without their content](commands.md#binary-files) too. A `.sql` dump is text, so its content is recorded.
- **Before the first send,** trops [shows which files would be sent, and asks](sharing.md#before-the-first-send-decided).

None of this is complete. Masking can miss a secret, and a secret inside an ordinary configuration file is still recorded.

If that happened, `trops remove <file>` [deletes the records of the file](commands.md#deleting-records) with their content. That is complete only for what was not sent yet. What was sent stays in the history of the shared repository, so change the password or the key. A secret in a command line or in kept output is not deleted.

## What is masked

Command lines, captured output and notes go through the same step. It replaces each secret with `[masked]`, and counts them. The rest of the text stays as it is.

| Form | Example |
|---|---|
| A value after a name that ends in a word such as password, secret, token or API key | `DB_PASSWORD=[masked]`, `--token [masked]`, `"apiKey": "[masked]"` |
| A login in an address or an HTTP header | `https://user1:[masked]@host1/`, `Authorization: Bearer [masked]` |
| The password option of some common tools | `sshpass -p [masked]`, `curl -u user1:[masked]` |
| A password sent through a pipe | `echo [masked] \| sudo -S ...` |
| Private keys, password hashes, and tokens with a well-known prefix | `[masked]` |

- A reference to a secret is kept, because it does not show the secret: `--password "$DB_PASSWORD"`, `TOKEN=$(...)` or `--password-file /run/pw`.
- Where a form is unclear, too much is masked rather than too little. For example, in `password: must be longer`, the word `must` is masked.
- A secret without any of these forms is not found, such as a password typed as a plain argument.
- Output is masked before it is cut to its size limit, because half a secret may not be recognized.
