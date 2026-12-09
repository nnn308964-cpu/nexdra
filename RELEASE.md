# Release process

Nexdra follows Semantic Versioning. While the project is below 1.0.0, minor releases may contain breaking changes; patch releases are reserved for compatible fixes. Pre-release identifiers are used in this order when appropriate: `alpha`, `beta`, and `rc`.

Examples include `v0.13.0-alpha.1`, `v0.13.0-beta.1`, `v0.13.0-rc.1`, and `v1.0.0`.

## Automatic releases

`.github/workflows/release.yml` publishes a release by itself. When the **CI** workflow finishes successfully on `main` and `release.conf` names a
version that has **no tag yet**, the workflow creates the annotated tag `v<version>` on exactly the commit CI tested, builds the archives and
`SHA256SUMS` from the committed files, and publishes a GitHub release (marked pre-release while the channel is not `stable`). A push that does not
change the version publishes nothing: a tag is never moved or re-created. So a release is: `sh scripts/set_version.sh X.Y.Z`, write
`updates/X.Y.Z/OVERVIEW.md`, update `CHANGELOG.md`, push, and let CI pass. Pushing a `v*` tag by hand, or running the workflow with an existing tag,
still works. Nothing is signed (no release signing key exists yet) and the release text says so.

## Release checklist

1. Confirm that `main` is green and the full project check passes.
2. **Identity: edit `release.conf` only (or run `sh scripts/set_version.sh X.Y.Z`)**; the script derives `VERSION`, the Cargo workspace version, `Cargo.lock`, the
   distribution manifest, the file list and the SBOM; documents must not state the name or version. Update `CHANGELOG.md`, release notes, and affected documentation. **Write `updates/<VERSION>/OVERVIEW.md`**: the explanation that the
   updater shows, scrollable, to every user while the update installs, and without which it refuses the update (see `updates/README.md`).
3. Run the release consistency checks and review the complete diff.
4. Create an annotated tag in the form `vMAJOR.MINOR.PATCH` with the pre-release suffix when applicable.
5. Create a GitHub pre-release for alpha, beta, and release-candidate versions. Mark only stable releases as latest.
6. Check `update/ownership.json`: a new top-level folder that holds user data must be listed as a user zone, and a new generated or build folder must be too. Run `python update/tests/test_update.py`.
7. Record known limitations, tested platforms, and verification results in the release notes.

Release branches are created only when maintenance is needed. New features continue on `main`; maintenance branches receive only approved fixes and security updates. Any backport must be recorded in the changelog.

Alpha, beta, and release-candidate builds are not promised to be stable. Users should verify the release notes before upgrading.
