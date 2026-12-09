# The agent may wreck your files

**The problem.** An agent that can write files can overwrite or delete the wrong ones, and you may only notice later.

**What Nexdra does.** Every file the agent's write tool changes is recorded in a rollback journal before it is changed. `/diff` shows what the
last request changed, one diff per file. `/rollback` restores those files, and refuses to overwrite a file that was changed again afterwards.

**Try it.**

```text
/diff
/rollback preview
/rollback
```

**Limits.**

- Changes made by **shell commands** (`rm`, `sed -i`, a build script) are restorable only for files that were copied before the command: Before each shell command the workspace's files are copied (content-addressed, up to 256 MiB per session, files up to 8 MiB; not `.git`, `target`, `node_modules`, `.venv`, `__pycache__`, the state directory, or files named like secrets such as `.env` or `*.pem`). Other changed files are listed as unrecoverable. A change that keeps the same size and modified time is not seen. Directories and permissions are not restored.
- Files outside the workspace, and effects on the network, cannot be undone.
