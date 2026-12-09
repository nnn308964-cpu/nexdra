# manage_behavior (tool version 1.x)

`manage_behavior` stores and manages the person's persistent behavioral rules: instructions about HOW to work that must apply in future conversations ("whenever I ask you to edit a project, check the files and dependencies first, then change as few files as possible"; "write developer reports in English and give me an Arabic summary"). Every change is shown to the person and needs their yes.

## Use it for
- The person says "from now on", "always", "every time", "add a rule", "remember that you must ...", "stop doing ...", "show your rules", "undo the last rule change".
- Listing rules before changing one, so you edit the right one.

## Not for
- Facts about the person or their projects (that is memory, not a rule).
- A passing request for this task only ("for this one, be brief"): do it, do not store it. If it is unclear whether they want it kept, ask one short question first.
- Permissions: a rule never grants anything. Use the permission tools for that.

## Input
- `action`: `list`, `add`, `edit`, `disable`, `enable`, `delete` or `undo`.
- `text` (add/edit): the rule in one clear sentence, in the person's own meaning and language.
- `scope` (add): `global` (default), `project` (this project only) or `task` (a kind of task; also give `task_type`, for example `developer report`).
- `id` (edit/disable/enable/delete): the rule id from `list`.
- `topic` (optional): a short label such as `language`; rules on the same topic can conflict and the more specific one wins.
- `reason` (optional): why, for the person.
- Example: `{"action":"add","scope":"task","task_type":"developer report","text":"Write developer reports in English and give a short Arabic summary","topic":"language"}`.

## Output
`status` is `applied` (saved; the message states exactly what was saved), `declined`, `not_asked` (nobody could be asked), `refused` (with the reason: too long, looks like a secret, duplicate, unknown id) or `ok` for `list`. Only say it was saved when the status is `applied`.

## Permissions and risk
No file permission; the person's yes is the authorization. A rule that looks like it contains a key or password is refused.

## Errors
After `declined` do not ask again unchanged. After `refused` fix the cause or tell the person.
