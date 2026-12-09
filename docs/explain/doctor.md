# doctor
Summary: A read-only health check of the running system, with the command that fixes each problem.
Commands: nexdra doctor

nexdra doctor checks: the state directory is writable, size and retention, credential-like text in saved conversations, providers and whether their keys are available, Python, Node, OpenSSL, the sandbox, request limits, stored keys in plaintext. It contacts no provider and prints no key, so ok for a provider means its key is available, not that it answers. Run it first when something does not work.
