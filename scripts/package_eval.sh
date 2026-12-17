#!/usr/bin/env bash
# Assemble the optional Linux evaluation tools from a common Cargo target directory.
set -euo pipefail
export LC_ALL=C
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
[[ $(uname -s) == Linux ]] || { echo "Run on the target Linux host" >&2; exit 1; }
bin=${1:-target/release}
out=${PIRGANO_PACKAGE_DIR:-target}
version=$(awk '/^\[workspace.package\]/{package=1} package && /^version = /{gsub(/"/,"",$3);print $3;exit}' Cargo.toml)
[[ -n "$version" && $("$bin/pirgano-eval" --version) == "pirgano-eval $version" ]] ||
  { echo "Rebuild pirgano-eval for this workspace" >&2; exit 1; }
name="pirgano-eval-$version-linux-$(uname -m)"
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
base="$stage/$name"
fixtures=scripts/bench_documents_fixtures
mkdir -p "$base"/{docs,examples/canarias} "$base/$fixtures" "$out"
for tool in pirgano-eval bench-search bench-replay bench-documents examples/mkqa; do
  install -m 755 "$bin/$tool" "$base/"
done
install -m 644 LICENSE packaging/eval/README.md "$base/"
install -m 644 examples/canarias/boe.toml "$base/examples/canarias/"
install -m 644 crates/pirgano-eval/README.md "$base/docs/pirgano-eval.md"
install -m 644 tools/bench-search/README.md "$base/docs/bench-search.md"
install -m 644 tools/bench-documents/README.md "$base/docs/bench-documents.md"
# Never pick up nearby captures, models or credentials.
install -m 644 "$fixtures/manifest.json" "$base/$fixtures/"
jq -er '.files | keys[]' "$fixtures/manifest.json" > "$stage/manifest"
while IFS= read -r file; do
  [[ $file =~ ^(BOE-B-[0-9-]+\.pdf|boe[0-9]+\.html|reference\.json)$ ]] ||
    { echo "Unexpected document fixture" >&2; exit 1; }
  install -m 644 "$fixtures/$file" "$base/$fixtures/"
done < "$stage/manifest"
(
  cd "$base"
  ./pirgano-eval bench-extract --help >/dev/null
  ./bench-documents --project-root "$PWD" fixtures check >/dev/null
  ./bench-search depth --help >/dev/null
  ./bench-search inline-review --help >"$stage/inline-help"
  grep -q -- '--ratings' "$stage/inline-help"
  ./bench-search relevance --help >"$stage/relevance-help"
  grep -q -- '--ratings' "$stage/relevance-help"
  ./bench-replay --help >"$stage/replay-help"
  grep -q -- '--without' "$stage/replay-help"
  ./bench-search agents --help >"$stage/agent-help"
  for option in --duckduckgo --record-providers --inline-pages; do
    grep -q -- "$option" "$stage/agent-help"
  done
  ./bench-search places-quality --help >"$stage/places-help"
  grep -q -- '--compare' "$stage/places-help"
  ./mkqa --help >"$stage/mkqa-help"
  for option in --verify --resume-from --skip-interrupted --reconstruct --diagnostics --review --ratings --show-text --read-top; do
    grep -q -- "$option" "$stage/mkqa-help"
  done
  find . -type f -print0 | sort -z | xargs -0 sha256sum > "$stage/digests"
  install -m 644 "$stage/digests" SHA256SUMS
  sha256sum --quiet -c SHA256SUMS
)
tar --sort=name --mtime="@${SOURCE_DATE_EPOCH:-0}" --owner=0 --group=0 \
  --numeric-owner --mode='u+rwX,go+rX' -cf - -C "$stage" "$name" |
  gzip -n >"$stage/$name.tar.gz"
install -m 644 "$stage/$name.tar.gz" "$out/"
(cd "$out" && sha256sum "$name.tar.gz" >"$name.tar.gz.sha256")
echo "$out/$name.tar.gz"
