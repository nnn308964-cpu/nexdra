# An update breaks your setup or needs heavy tools

**The problem.** Updating an agent tool can overwrite your settings, delete what you created, or require a package manager you do not have.

**What Nexdra does.** `nexdra update` compares what was installed, what is on disk and what the repository now contains. It changes system
files only and never touches your configuration, data, `local/` folder or projects. If you changed a system file it refuses to run, before
anything is written. It keeps a backup and can roll back. It needs only Python's standard library.

**Try it.**

```text
nexdra update status
nexdra update check
nexdra update rollback
```

**Limits.**

- The update archive is **not signed** (no signing key is published yet). It is checked against the repository's file manifest, not against a signature.
- The same update commands route clean Git checkouts through the Git engine and portable/standalone installs through the snapshot engine. Git updates require a configured HTTPS upstream and a clean fast-forward; dirty or diverged checkouts are refused without overwriting local work. Use `nexdra update recover` after an interrupted Git transaction.
- Updates from a source other than the official repository are shown as an unofficial source in `nexdra update status`.
