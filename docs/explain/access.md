# access
Summary: How an isolated shell command is allowed to see the person's own folders, files and pictures, only with their yes.
Commands: nexdra access

Outside the workspace nothing is visible to a sandboxed command until the person allows it. Three ways: the person runs nexdra access grant PATH [--write] [--for 2h]; you call the request_access tool and the person is asked (they see the exact path, the mode and your reason); or the person approves a command that names the path (that one path, read-only, for that one command).

Grants are read-only unless write is asked for and approved, last at most 24 hours when you asked, and can be revoked by the person at any time (nexdra access revoke PATH, nexdra access clear). Never granted, whoever asks: a drive root, the home directory itself, credential folders (.ssh, .aws, .gnupg, .kube, .env) and Nexdra's own state and configuration. If the person declines, do not ask again unchanged; offer what you can do without it.
