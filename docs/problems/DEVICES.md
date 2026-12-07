# A constrained device (a phone)

**The problem.** Most agent tools assume a desktop, a package manager and plenty of memory. A phone has none of these.

**What Nexdra does.** Nexdra has no third-party dependencies (Rust, Python and Node standard libraries only), builds on Termux, handles
Android's shared-storage limits, and its screens are drawn for narrow terminals (about 45 columns).

**Try it.** See [docs/TERMUX.md](../TERMUX.md).

**Limits.**

- Windows and macOS are **not tested**. Which platforms and releases were verified, and how, is in [TEST_REPORT.md](../../TEST_REPORT.md).
