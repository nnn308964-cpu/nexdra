# redaction
Summary: Credentials are removed from saved conversations, and an old save can be cleaned.
Commands: nexdra redact-saved

Snapshots, plan checkpoints and suspended-task records pass through a pattern filter before they are written: provider and cloud keys, GitHub tokens, JWTs, Bearer tokens, PEM private keys, passwords in URLs and password= assignments become [REDACTED]. nexdra redact-saved lists what an older save holds; nexdra redact-saved --apply rewrites it. It does not find a secret with no recognisable shape, and a key that was already pasted must still be revoked.
