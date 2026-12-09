# sandbox
Summary: Optional isolation for shell commands: read-only filesystem, hidden home, writable workspace only, no network.
Commands: nexdra sandbox

Turn it on with the environment variable NEXDRA_SANDBOX=auto (off by default). Linux uses Bubblewrap; macOS uses Seatbelt (its live test passed on one macOS CI runner; other versions and real toolchains are untested); Windows and Android/Termux have no sandbox, so shell commands are refused while it is on.

When it is on: the whole filesystem is read-only, the home directory is hidden, only the workspace is writable, and there is no network unless NEXDRA_SANDBOX_NET=1. Paths a build needs from home (a toolchain, a cache) are added with NEXDRA_SANDBOX_READABLE or NEXDRA_SANDBOX_WRITABLE.

If a command cannot see a file the person owns, do not look for another route: call request_access (see the access page). It covers the sh shell tool only, not PowerShell or the Read and Write tools. It limits what a command can reach; it is not a boundary against a determined attacker.
