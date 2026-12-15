#!/usr/bin/env bash
# Package the opt-in CLI and trusted readers. Never package data, weights, or cached media.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
binary=${1:-target/release/pirgano}
"$binary" --help | grep -q '^  extract ' || { echo 'Build pirgano with --features social-extract first' >&2; exit 1; }
version=$("$binary" --version | awk '{print $2}')
name="pirgano-social-$version-$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)"
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
base="$stage/$name"
mkdir -p "$base/extensions/social" "$base/extensions/documents" target
cp "$binary" "$base/pirgano"
cp LICENSE "$base/"
cp extensions/social/{README.md,*.py,pirgano-ocr} "$base/extensions/social/"
cp extensions/documents/{README.md,pirgano_documents.py} "$base/extensions/documents/"
(cd "$base" && unset PIRGANO_SOCIAL_EXTENSION && ./pirgano extract --help >/dev/null)
tar -C "$stage" -czf "target/$name.tar.gz" "$name"
(cd target && sha256sum "$name.tar.gz" >"$name.tar.gz.sha256")
echo "target/$name.tar.gz"
