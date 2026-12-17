# Releasing pirgano

Releases are built by `.github/workflows/release.yml`. The GitHub-only
distribution uses numeric tags such as `0.2.3`. Tags prefixed with `v`
also trigger PyPI and npm publication and require the registry setup below.

## GitHub-only releases

Run CI and manually dispatch the release workflow on the candidate commit.
Select `social_bundle` for separate experimental archives. Check that the
five platform jobs and the verification job pass. Download the `dist-*`
artifacts into `wheels/` and run the same verifier as the workflow.
Package each verified directory under `bins/` as `pirgano-<os>-<cpu>.tar.gz`.
Keep the optional social archives separate. Check their hashes and include
all archives and wheels in the release's `SHA256SUMS`. Publish a GitHub
Release using the numeric tag on the tested commit.

## Cutting a release with registry uploads

1. Set `version` in `Cargo.toml` (`[workspace.package]`), refresh `Cargo.lock` with `cargo check` and commit both. Run the release workflow manually first to check all platforms without publishing. The npm launcher's
   `version` and `optionalDependencies` are rewritten from `Cargo.toml` at publish time, so they
   do not need a manual edit.
2. Push a tag matching the version, for example `git tag v0.2.3 && git push origin v0.2.3`.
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

The publish job re-verifies every artifact against those checksums, matches the wheel filename
and embedded platform tag, checks the executable architecture and compares its bytes with
the wheel script. The default wheel must reject `extract --help`.

The Linux jobs also evaluate the installed release executables in a loopback-only
network namespace. The 54 base and 71 social checks use the same pinned reference
as CI. Separate `checks-<platform>` artifacts retain the snapshots. To enforce
optional size budgets in bytes for both Linux architectures, set repository
variables `PIRGANO_RELEASE_MAX_BYTES` and/or `PIRGANO_SOCIAL_MAX_BYTES`.
Unset variables leave size informational. Use the paired
[offline benchmark](../crates/pirgano-eval/README.md#measure-performance-alongside-output-quality)
on a quiet host for timing budgets.

The [experimental social extension](../extensions/social/README.md) has a separate build.
Select **social_bundle** in a manual release run to build the optional binary on all five
platforms. Each job tests the unpacked executable with a synthetic TikTok post and stores
an `experimental-social-<os>-<cpu>` workflow artifact with the archive and checksum.
The staging wheel stays on the runner. Tag builds and public registries only receive the
default build. For a local archive, build with `--features social-extract` and run
`bash scripts/package_social.sh`. Set `PIRGANO_PACKAGE_DIR` to change the output directory.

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
