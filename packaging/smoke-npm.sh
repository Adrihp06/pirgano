#!/usr/bin/env bash
# Clean-install smoke test for the npm launcher plus one platform package.
# Packs both tarballs, installs them into an empty project and runs the launcher.
# Usage: packaging/smoke-npm.sh <os> <cpu> <path/to/pirgano[.exe]> <version>
# os/cpu use Node's names: linux|darwin|win32, x64|arm64.
set -euo pipefail

os=${1:?usage: smoke-npm.sh <os> <cpu> <binary> <version>}
cpu=${2:?}
binary=${3:?}
version=${4:?}

root=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

node "$root/packaging/npm/make-platform-package.mjs" "$os" "$cpu" "$binary" "$version" "$work/out"

cp -R "$root/packaging/npm/pirgano-search" "$work/out/pirgano-search"
node -e '
  const fs = require("fs"), dir = process.argv[1], v = process.argv[2];
  const p = JSON.parse(fs.readFileSync(dir + "/package.json", "utf8"));
  p.version = v;
  for (const k of Object.keys(p.optionalDependencies)) p.optionalDependencies[k] = v;
  fs.writeFileSync(dir + "/package.json", JSON.stringify(p, null, 2) + "\n");
' "$work/out/pirgano-search" "$version"

mkdir -p "$work/tgz"
npm pack --silent --pack-destination "$work/tgz" "$work/out/pirgano-search-$os-$cpu" >/dev/null
npm pack --silent --pack-destination "$work/tgz" "$work/out/pirgano-search" >/dev/null

# Install the two tarballs explicitly; --omit=optional keeps npm from trying to fetch the
# not-yet-published platform package from the registry. This is exactly the layout npm creates
# for a real install, so the launcher's require.resolve has to find the sibling package.
mkdir -p "$work/smoke"
(
  cd "$work/smoke"
  npm init -y >/dev/null
  npm install --omit=optional --no-audit --no-fund "$work"/tgz/*.tgz >/dev/null
  unset PIRGANO_BINARY
  actual=$(node_modules/.bin/pirgano --version)
  [[ "$actual" == "pirgano $version" ]] || { echo "unexpected version: $actual"; exit 1; }
  node_modules/.bin/pirgano --help >/dev/null
)
echo "npm smoke ok: pirgano-search-$os-$cpu@$version"
