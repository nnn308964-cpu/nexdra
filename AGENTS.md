# Instructions for AI assistants working on Nexdra

Read this file completely before you change anything. These rules apply to every AI coding assistant (Claude, Copilot, Cursor, Codex, Gemini and
others) and complement [PROJECT_RULES.md](PROJECT_RULES.md) and [CONTRIBUTING.md](CONTRIBUTING.md). A human owner reviews and merges.

## 0. The rule that matters most: versions

Wrong or mixed-up version numbers have already caused real confusion in this repository (a README announcing an old version, a test report titled
with another one, an architecture note describing a release that did not exist yet). **Treat every version number as a claim that must be true,
dated and in the right place.** Before you write or change a version number, a release statement or a test result, stop and follow this section.

1. **One source of truth: `release.conf`.** It holds the product name, slug, version, channel and repository. Never type the current version by hand
   into `VERSION`, `Cargo.toml`, `Cargo.lock`, the manifests or the SBOM: run `sh scripts/set_version.sh X.Y.Z`, which derives all of them.
2. **Documents never state the current version.** `README.md`, `ARCHITECTURE.md`, `CONTRIBUTING.md`, `ROADMAP.md`, `SECURITY.md` and
   `ALPHA_RELEASE_NOTES.md` say "the version in the `VERSION` file" or "the current release". `scripts/release_check.py` fails when they contain it.
3. **Historical versions are allowed only as history, and must say so**: "introduced in 0.15.5", "since 0.14.0", "written against 0.13.0".
   Never write "this repository is X", "the current release is X" or a version in a document's title: they go stale at the next release. The
   release check reports them.
4. **Every test result names what it covers.** In `TEST_REPORT.md` and `docs/FEATURES.md` each result says the release or commit, the environment
   (OS, tool versions) and who ran it. A result for one release is never presented as the result of another. If you did not run something, write
   "not run" - never "passed", and never reuse an older number for a newer release.
5. **Every release explains itself.** A new version needs: `updates/<version>/OVERVIEW.md` (written for a person: what changes, what stays theirs,
   what to do afterwards, how to undo it, known limits), a `CHANGELOG.md` section (newest first, same version), and updated documents for any
   behaviour that changed. `set_version.sh` creates the OVERVIEW template; write it.
6. **Check before you finish.** Run `python3 scripts/release_check.py --audit` (no network, nothing is changed): it lists every version string in
   the documents with its file and line and flags the ones that break rules 2 and 3. Fix every finding, then run `sh scripts/gen_manifests.sh`
   (the manifest hashes every file) and commit the regenerated `manifests/files.sha256` together with your change.
7. **Do not "fix" a version by guessing.** If you do not know which release a statement belongs to, find out (`git log`, `CHANGELOG.md`,
   `updates/*/OVERVIEW.md`) or write that it is unknown. Say in your final message which version numbers you touched and why.

## 1. Honesty about what was verified

- Never write that something works, passes or was tested unless you ran it in this session and saw it. Say what ran, where, and what did not.
- Keep the status vocabulary of `docs/FEATURES.md` (Implemented, Tested, Experimental, Partially Implemented, Planned, Not Available).
- CI results belong to a commit. When you cite one, give the commit. A red job is reported as red, with its reason if known.
- Windows, macOS, Linux ARM64 and Android devices are verified only where `TEST_REPORT.md` says so.

## 2. Integrity and security (never weaken these)

- Never regenerate `manifests/files.sha256` from files you did not just commit, and never relax the manifest, signature or update checks to make
  a test pass. The manifest comes from the release; installed files are checked against it.
- Never commit secrets (keys, tokens, `.env`). Never print or store a credential; secrets are referenced by alias.
- No third-party dependencies (Rust standard library, Python standard library, Node built-ins). See [DEPENDENCIES.md](DEPENDENCIES.md).
- Do not hide a symptom in the interface when the cause is in the runtime; do not disable memory or suppress errors to silence a test.
- Do not edit system files of an installed copy; change the repository and release it.

## 3. How to work

- Documentation and code comments are in English. Keep documents factual and consistent with the code; update them in the same change.
- Run the checks that apply (`bash scripts/check.sh` runs everything; the Python, Node and Rust suites can be run separately). If a tool is
  missing, say that the check did not run.
- Small, reviewable changes; clear commit messages; no unrelated edits.
- Committed files use LF line endings and the manifest generator hashes line-ending-neutral content; do not convert line endings of existing files.
