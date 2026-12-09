# storage
Summary: What uses the state directory, and an optional retention policy that removes old saved data.
Commands: nexdra storage

nexdra storage shows sizes per folder. nexdra storage set KEY DAYS (keys: snapshots_days, journal_days, checkpoints_days, tasks_days, tool_memory_days) sets an age limit, off removes it. Nothing is removed until a policy is set AND nexdra storage prune --apply is run; prune alone is a dry run.

Removing a snapshot ends --resume for that conversation; removing a journal ends rollback for that session. Never removed: the event log, user memory, the secret vault and keys. The person decides; do not run prune --apply on your own.
