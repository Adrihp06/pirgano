#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# The upstream git trees contain over 1 GiB of weights. Fetch only source.
set -euo pipefail
cd "$(dirname "$0")"
mkdir -p vendor
stage=$(mktemp -d vendor/.source.XXXXXXXX)
trap 'rm -rf "$stage"' EXIT

source_only() {
    local name=$1 rev=$2 dir="$stage/$1"
    if [[ -d vendor/$name ]]; then
        [[ $(cat "vendor/$name/REVISION") == "$rev" ]] ||
            { echo "Unexpected revision in vendor/$name" >&2; exit 1; }
        return
    fi
    git init -q "$dir"
    git -C "$dir" remote add origin "https://github.com/dkaraush/$name.git"
    git -C "$dir" config remote.origin.promisor true
    git -C "$dir" config remote.origin.partialclonefilter blob:none
    git -C "$dir" fetch --quiet --depth=1 --no-tags --filter=blob:none origin "$rev"
    git -C "$dir" checkout "$rev" -- Cargo.toml LICENSE README.md src
    rm -rf "$dir/.git"
    echo "$rev" > "$dir/REVISION"
    mv "$dir" "vendor/$name"
}

source_only tinyasr 169abbc3984a909935e89b4b538fa70844863233
source_only tinylid 64739ceb84a49d2b57bf2b017ac5a70cb6659a4f
