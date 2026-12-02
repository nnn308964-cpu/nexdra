# Linux

Status: **Tested** on Linux x86_64 (see [TEST_REPORT.md](../../TEST_REPORT.md) for the environment). Linux ARM64 has not
been run.

Linux-specific behaviour the code relies on: `/proc/<pid>` for stale-lock detection (host), POSIX process groups for
killing command trees (shell tool), symlink semantics, `O_EXCL` lock files. These live behind `platform` adapters.
