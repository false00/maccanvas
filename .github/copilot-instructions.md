# MacCanvas repository instructions

## Releases (strict provenance rule)

- **Never create GitHub Releases or upload release binaries from a local machine.** Do not run `gh release create` or `gh release upload` locally under any circumstances.
- **Every official release and every release asset must be built, verified, and uploaded exclusively by GitHub Actions** via `.github/workflows/release.yml` (authored and uploaded by `github-actions[bot]`).
- **Standard release flow:**
  1. Merge the version-bumped PR into `main` after CI passes.
  2. Create and push the version tag matching `Cargo.toml` (`git tag -a vX.Y.Z -m "MacCanvas vX.Y.Z"` and `git push origin vX.Y.Z`). Pushing `v*` automatically triggers `.github/workflows/release.yml`.
  3. Wait for the `Portable Windows release` workflow run to complete and publish the immutable assets as `github-actions[bot]`.
  4. If custom release notes are needed after GitHub Actions publishes the release, only edit the markdown body (`gh release edit vX.Y.Z --notes-file ...`) — never touch or re-upload assets.
  5. Verify via `gh api repos/false00/maccanvas/releases/tags/vX.Y.Z` that `.author.login` and every `.assets[].uploader.login` are `github-actions[bot]`.
- `scripts/Package-Release.ps1` is executed by `.github/workflows/release.yml`. Running it locally is only for dry-run verification; local `dist/` outputs must never be uploaded to GitHub Releases.
