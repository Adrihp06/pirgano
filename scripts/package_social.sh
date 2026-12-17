#!/usr/bin/env bash
# Package the opt-in CLI and trusted readers. Never package data, weights, or cached media.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
os=$(uname -s | tr '[:upper:]' '[:lower:]')
exe=pirgano
case "$os" in
  mingw*|msys*|cygwin*) os=windows; exe=pirgano.exe ;;
esac
binary=${1:-target/release/$exe}
"$binary" --help | grep -q '^  extract ' || { echo 'Build pirgano with --features social-extract first' >&2; exit 1; }
version=$("$binary" --version | awk '{print $2}')
expected=$(awk '/^\[workspace.package\]/{package=1} package && /^version = /{gsub(/"/,"",$3);print $3;exit}' Cargo.toml)
[[ "$version" == "$expected" ]] || { echo "Expected pirgano $expected, found $version" >&2; exit 1; }
name="pirgano-social-$version-$os-$(uname -m)"
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
base="$stage/$name"
out=${PIRGANO_PACKAGE_DIR:-target}
mkdir -p "$base/extensions/social" "$out"
cp "$binary" "$base/$exe"
cp LICENSE "$base/"
cp extensions/social/{README.md,MODELS.md} "$base/extensions/social/"
# The extractor, capture page and model catalogue must work without any interpreter.
(cd "$base" && PATH=/nonexistent "./$exe" extract --help >/dev/null &&
  PATH=/nonexistent "./$exe" extract --list-models >"$stage/models.json")
grep -q '"speech"' "$stage/models.json"
grep -q '"ocr"' "$stage/models.json"
tar -czf "$out/$name.tar.gz" -C "$stage" "$name"
(
  cd "$out"
  if command -v sha256sum >/dev/null; then
    sha256sum "$name.tar.gz" >"$name.tar.gz.sha256"
  else
    shasum -a 256 "$name.tar.gz" >"$name.tar.gz.sha256"
  fi
)
echo "$out/$name.tar.gz"
