# Releasing pirgano

Releases are built and published by `.github/workflows/release.yml`. Nothing is published until
every platform has passed its smoke test and every artifact has a checksum.

## Cutting a release

1. Set `version` in `Cargo.toml` (`[workspace.package]`), refresh `Cargo.lock` with `cargo check` and commit both. Run the release workflow manually first to check all platforms without publishing. The npm launcher's
   `version` and `optionalDependencies` are rewritten from `Cargo.toml` at publish time, so they
   do not need a manual edit.
2. Push a tag that matches the version, e.g. `git tag v0.1.0 && git push origin v0.1.0`.
   The workflow refuses to build if the tag and `Cargo.toml` disagree.
3. Watch the `release` run. `workflow_dispatch` builds and smoke-tests the same artifacts but
   never publishes, so you can dry-run a change.

## What runs before publish

Each of the five targets (linux x64/arm64, macOS x64/arm64, Windows x64) builds a wheel with
maturin, then:

- installs the wheel into a fresh virtualenv and runs `pirgano --version` and `pirgano --help`;
- packs `pirgano-search` (launcher) and `pirgano-search-<os>-<cpu>` (this platform's binary), installs
  both tarballs into an empty npm project and runs the launcher — the same layout npm produces on
  a real install;
- writes a `SHA256SUMS` covering the wheel and the raw binary.

The publish job re-verifies every artifact against those checksums and checks that each wheel
filename carries the released version before it uploads anything to PyPI, npm or GitHub.

## Published artifacts

- PyPI: `pirgano-search` (wheels, trusted publishing + PEP 740 attestations).
- npm: `pirgano-search` and one `pirgano-search-<os>-<cpu>` package per platform, with provenance.
- GitHub release: `pirgano-<os>-<cpu>.tar.gz` (binary plus a `pirgano.sha256` or `pirgano.exe.sha256`), the wheels, and a
  `SHA256SUMS` file covering every asset.

## Verifying a download

```sh
sha256sum -c SHA256SUMS                                  # GitHub release assets
sha256sum -c pirgano.sha256                                # inside a platform tarball
shasum -a 256 -c SHA256SUMS                              # macOS
pip download --no-deps pirgano-search && pip hash pirgano_search-*.whl
npm view pirgano-search dist.integrity                     # npm integrity
```

## One-time setup

- PyPI: a trusted publisher for this repository, workflow `release.yml`, environment `pypi`.
- npm: a granular publish token in the repository secret `NPM_TOKEN`; provenance is enabled by the
  `id-token: write` permission the workflow already requests.
- GitHub: protect the `pypi` environment if you want a manual approval gate on publishing.

## Runner notes

Runners are pinned to currently supported images: `ubuntu-24.04`, `ubuntu-24.04-arm`,
`macos-15-intel` (Intel), `macos-15` (Apple Silicon) and `windows-2025`. Linux wheels are built
in the `manylinux_2_28` container, so they need glibc 2.28 or newer.

## First public release

Run the manual workflow on the candidate commit while the repository is private.
Check all five builds and the final verification job. The manual workflow skips all
three publication steps. Keep the candidate untagged until the following are complete.

- Review the repository history, fixtures, CI logs and artifacts for public disclosure.
- Confirm the repository is public and the PyPI publisher is bound to
  `Adrihp06/pirgano`, `release.yml`, environment `pypi`, project `pirgano-search`.
- Check npm access to the launcher and all five platform packages. Set `NPM_TOKEN`
  in GitHub Actions. A tag build checks repository visibility and token presence
  before uploading to PyPI. It cannot verify package ownership or token permissions.
- Tag the exact tested commit. If a registry upload fails, check the versions already
  published before retrying. Publication across registries is not atomic.
