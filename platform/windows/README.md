# Windows

Status: NOT SUPPORTED, NOT TESTED. Nothing has been compiled or run on Windows.

Known gaps that would block a port (not exhaustive, none verified by running):
- shell tool and command analysis assume a POSIX shell and POSIX paths;
- process-group termination uses Unix primitives;
- the state lock uses `/proc` and never steals a lock elsewhere;
- Python is launched as `python3`, Node/TypeScript via `node` type stripping;
- path confinement tests use Unix symlink behaviour.

The CI workflow has an experimental Windows job that is expected to fail until this work is done.
