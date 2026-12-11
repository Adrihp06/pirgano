#!/usr/bin/env sh
# Source before `cargo build` on machines without a system libclang (needed by the
# `impersonate` feature, which builds BoringSSL). Uses the libclang Python wheel:
#   uv venv ~/.local/share/libclang && uv pip install --python ~/.local/share/libclang/bin/python libclang
#   . scripts/build-env.sh && cargo build --release
lc=$(find "${LIBCLANG_VENV:-$HOME/.local/share/libclang}" -name 'libclang.so' -path '*clang/native*' 2>/dev/null | head -1)
[ -n "$lc" ] && export LIBCLANG_PATH="$(dirname "$lc")"
gi=$(ls -d /usr/lib/gcc/*/*/include 2>/dev/null | tail -1)
[ -n "$gi" ] && export BINDGEN_EXTRA_CLANG_ARGS="-I$gi"
