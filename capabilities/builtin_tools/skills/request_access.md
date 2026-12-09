# request_access (tool version 1.x)

`request_access` asks the PERSON to let your sandboxed shell commands see a folder or file outside the workspace (their documents, pictures, another project). You cannot grant it yourself; only the person's yes does. It exists only while the sandbox is on.

## Use it for
- A command failed because a folder the person asked you to work with is not visible to the sandbox. Ask for that folder, read-only unless you must change it.

## Not for
- Credential folders (`.ssh`, `.aws`, `.gnupg`, `.kube`, `.env`), the home directory itself, a drive root, or Nexdra's own state and configuration: these are refused without asking the person.
- Getting around a refusal. If the person declines, do not ask again unchanged; offer what you can do without it.

## Input
- `path` (required): the folder or file, as the person named it.
- `mode`: `read` (default) or `write`. Ask for `write` only when you must change files there.
- `reason` (required): one sentence, shown to the person with the exact path and mode.
- `duration_seconds` (optional, at most 86400): how long you need it; the default is 24 hours.
- Example: `{"path":"/home/me/Pictures/holiday","mode":"read","reason":"you asked me to sort these photos"}`.

## Output
`status`: `granted` (use the path now), `already_granted`, `denied` (with why), `queued` (nobody could be asked: the request waits for the person and has NO effect yet; carry on with what does not need it and tell them what is waiting), or `not_needed` (the sandbox is off).

## Permissions and risk
The person is asked through the normal approval prompt. Write access is shown as high risk. Grants are read-only unless write was approved, end by themselves, and the person can revoke them at any time.

## Errors
A path that does not exist, or one of the never-granted paths, returns `denied` with the reason. Do not retry it unchanged.
