# Nexdra Project Rules

- The project is licensed under **GNU GPLv3**.
- Any distributed modified version or derivative project must remain open source and compatible with GPLv3.
- When copying or deriving from the project, retain the name **nexdra** and include the original repository link: <https://github.com/nnn308964-cpu/nexdra>.
- Contributions are open to everyone, but the repository owner is the sole reviewer and merger.
- All types of changes are accepted if they pass the tests and the owner's review.
- The `main` branch is protected. Contributors may not push directly; the owner may bypass protection when necessary.
- Every Pull Request must describe the change and its reason, include successful tests, and update documentation when needed.
- Passwords, API keys, secrets, private data, and temporary build output must not be committed.
- Third-party code or dependencies from other projects must not be added.
- Commit messages must be clear, and documentation must be updated when behavior or interfaces change.
- Changes that fail tests or violate GPLv3 or these rules must not be merged.
- Security vulnerabilities must not be reported in public Issues; use GitHub's private security reporting process described in `SECURITY.md`.
- Harassment, discrimination, threats, and abuse are prohibited. The owner may close violating content and ban contributors for repeated or severe misconduct.
- The project uses Semantic Versioning with `alpha`, `beta`, and `rc` suffixes, such as `0.13.0-alpha`.
- System files of an installed Nexdra are not edited by users who want updates: user data goes to the configuration and data directories or to `local/`; customised systems follow their own fork through `nexdra update source set` (see `docs/UPDATES.md`). New top-level user-facing folders must be added to `update/ownership.json`.
- Required CI checks must pass before merging: formatting, Clippy, tests, build, and release-consistency checks.
- Issues and Pull Request templates must be used, and review conversations must be resolved before merging.
- GitHub tags use the `vMAJOR.MINOR.PATCH` format, and alpha, beta, and release-candidate versions are published as pre-releases.
