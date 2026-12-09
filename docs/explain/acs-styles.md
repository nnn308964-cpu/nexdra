# acs-styles
Summary: Named presets of the permission policy: standard, strict, read-only, edit, review, turbo, unattended.
Commands: nexdra acs

nexdra acs style shows the current style and the list; nexdra acs style --to NAME --reason TEXT applies one (the person's command, audited). A style only bundles the policy settings: which of read, write and execute are granted without asking, the highest automatic risk (never above YELLOW), the baseline and the grant lifetime. Network, delete, install, secrets and administration always ask in every style.

standard: read, write and execute are automatic for 15 minutes. strict: everything asks, reading too. read-only: only reading is automatic; it does not forbid writing (rules do). edit: read and write automatic, commands ask. review: each write asks, grants last 2 minutes. turbo: automatic for hours; use it inside the sandbox. unattended: for sessions where nobody can answer, so whatever needs a person is refused or queued. If a style blocks something you need, say what and why; do not look for another route.
