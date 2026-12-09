# rollback
Summary: Undo the files a request changed, including what shell commands changed.
Commands: nexdra rollback

Before each shell command the workspace files are copied (up to 256 MiB per session, files up to 8 MiB, never secret-named files such as .env, not .git, target, node_modules). nexdra rollback restores what the write tool and shell commands created, changed or deleted, and leaves alone any file the person changed afterwards. Files that could not be copied are listed as unrecoverable. Directories and permissions are not restored. Use nexdra rollback --dry-run to see what would happen.
