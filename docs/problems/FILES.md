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

- Only changes made by the agent's file-writing tool are recorded. Changes made by **shell commands** (`rm`, `sed -i`, a build script) are not
  in the journal and cannot be rolled back. A snapshot before shell commands is planned, not implemented (see the [roadmap](../../ROADMAP.md)).
- Files outside the workspace, and effects on the network, cannot be undone.
