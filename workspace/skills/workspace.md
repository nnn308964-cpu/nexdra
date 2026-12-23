# workspace tool

Projects, folders, notes, ideas, decisions, resources, milestones and custom types in the person's workspace, with typed relationships. You propose; the tool validates, commits atomically and reads back. Report only what the result says (`verified`).

- **Before creating anything, call `resolve`** with the person's intent (`verb`, `noun`, `name`, `project`, `explicit_new_project`, `workspace_level`, `destination_folder`). Follow its decision: `ask_the_user` means ask that question, in plain words, and wait; `inbox` means create nothing yet. The word "new" does not mean a new project. Set `explicit_new_project` only when the person clearly asked for a new project or workspace.
- `focus` a project when the conversation is about it: reads and writes then stay inside it. Another project's items are not visible unless the person asked across projects (`cross_project`).
- `create_project` with a `design` (complexity simple|medium|large, rationale, folders with optional parent, notes): size the structure to the goal. A simple request gets a few folders, not dozens. Use `check_design` to test a design without writing. A design is your proposal; the person can change it.
- `create_object` needs `type` and `fields` that match the type's schema (see `types`). `define_type` adds a custom type (versions may only add optional fields or options).
- `link` uses a fixed vocabulary (contains, references, related_to, depends_on, blocks, generated_by, supersedes, attached_to, derived_from, parent_of) or a user-defined `x_name`. `depends_on` and `blocks` are blocking, the rest inform. Cycles and a second parent are refused.
- Your changes are labelled `proposed`/`inferred`, never `user_confirmed`. Do not present them as the person's confirmed facts.
- Use `op_key` when a retry is possible: the same key never creates a second copy.
- Archiving a project is `update` with `status: "archived"`; it keeps everything.

## Files
- Files are objects of type `file_asset`. Managed files live in the workspace (revisions, hash-checked); referenced files stay where they are. Reading or writing the person's own folders needs the person to have granted the folder (`grant_add` asks the permission engine). `import_file` copies in, `reference_file` records in place.
- `replace_content` adds a revision; nothing is overwritten. `trash_file` moves to the trash and `restore_file` brings it back. You cannot delete permanently directly.
- To delete permanently, or to change many files at once, build a plan: `plan_create` with `steps` (`trash`, `restore`, `move`, `rename`, `purge`). Nothing changes yet; show the person the `preview`, `warnings` and `problems`. A plan that deletes for good or touches more than 5 files needs the person's approval: `plan_execute` with the plan's `hash` triggers the permission prompt. A plan that deletes for good also needs the `prepared_id` the person's approval returned: pass it as `prepared_id` together with `hash`; it works once, for that exact plan only, and you cannot create one yourself. Never run a plan that has `problems`. `plan_undo` reverses what can be reversed (a permanent delete cannot be).
- `duplicates` only suggests; never merge or delete from it without the person's decision.

## Finding, sorting and continuing
- `search` (text, `query` filters, `query.content` to look inside text files) says why each result matched. Collections group things without moving them. `inbox_capture` keeps something without deciding where it belongs; `inbox_suggest` only suggests (with a reason and confidence); `inbox_file` files it only when the person said where. A rule you create with `rule_create` stays disabled until the person enables it.
- `context`, `resume`, `handover`, `health`, `portfolio` and `attention` are computed from stored records. Say what they say, including `unconfirmed`/`outdated` marks and the reasons for each signal; do not add risks they did not report.
- `sync_status` shows devices, conflicts and missing content. You cannot start a sync or resolve a conflict: the person does that. Sync is encrypted and signed with a shared secret. You also cannot change the autonomy mode (`mode_get` shows it): in `suggest` you may only read, search, `simulate` and propose plans.
- `backup_create` writes a verified backup folder; referenced files are not in it.
