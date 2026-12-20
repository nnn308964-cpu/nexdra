# Dependencies

## Direct dependencies
None. The Rust kernel uses only the standard library. The Python SDK uses only the Python standard library (json, sys). The TypeScript SDK uses only Node built-ins (node:readline).

## Bundled assets (not code dependencies)
| Asset | Files | Licence | Notes |
|---|---|---|---|
| IBM Plex Sans (Latin 400/500/600) | `protocols/sdk/web/ibm-plex-sans-latin-*.woff2` | SIL OFL 1.1 | web interface type, unmodified |
| IBM Plex Sans Arabic (400/600) | `protocols/sdk/web/ibm-plex-sans-arabic-arabic-*.woff2` | SIL OFL 1.1 | web interface type, unmodified |
| IBM Plex Mono (Latin 400/500) | `protocols/sdk/web/ibm-plex-mono-latin-*.woff2` | SIL OFL 1.1 | identifiers and code, unmodified |

They are data files served from the same origin. No package manager, build step or code from them is used, and the licence texts ship next to them.

## Toolchain
- Rust 1.97 (edition 2021)
- Python 3.13 (SDK and fixtures), Node 22 with native TypeScript type stripping (SDK and fixtures)
- TypeScript compiler 7 is installed but not used

## Candidates (not adopted)
| Candidate | Purpose | Decision | Trigger to adopt |
|---|---|---|---|
| serde / serde_json | shared JSON protocol | deferred, see D-003 | package installs allowed and protocol complexity justifies it |

## Optional system tool (not a dependency of the build)
| Tool | Used for | Notes |
|---|---|---|
| OpenSSL 3 command-line (`openssl`, or the binary named by `NEXDRA_OPENSSL`) | AES-256-CBC sealing of waiting sub-agent conversations; Ed25519 registry signatures | Required only at run time for those two features, which fail closed without it. No crate or package is added. Termux: `pkg install openssl-tool`. |

## Audit
Last run: not applicable, no dependencies. `cargo tree` must print only `nexdra-kernel`.
