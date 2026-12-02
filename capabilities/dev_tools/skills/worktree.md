# worktree_create / worktree_list / worktree_remove (tool version 1.x)

Work on a change in an isolated checkout so the main working tree stays untouched. Requires `git` and a repository.

- `worktree_create {name, base?, repo?}` makes `.nexdra/worktrees/<name>` on a new branch `nexdra/<name>` (from `base` or the current HEAD).
- `worktree_list` shows all worktrees.
- `worktree_remove {name, force?}` deletes it and its branch; refused if it has uncommitted changes unless `force` is true (then the changes are discarded and reported).
- Names: letters, digits, `-`, `_`, `.`. Same permission as running a command.
