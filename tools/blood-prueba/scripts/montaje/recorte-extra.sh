#!/bin/bash
# todo a "z", también las bibliotecas que Pírgano compila para velocidad
export W=$HOME/.cache/pirgano-blood; export LIBCLANG_PATH=$W/llvm/lib PATH=$W/py/bin:$PATH
export BINDGEN_EXTRA_CLANG_ARGS="-I$(gcc -print-file-name=include)" CARGO_BUILD_JOBS=5 CARGO_TARGET_DIR=$W/target
cd ~/orca/workspaces/pirgano/prueba-blood; out=$W/recorte2
until grep -q FIN $out/tabla.txt; do sleep 5; done
C=(); for p in $(sed -n 's/^\[profile.release.package.\(.*\)\]/\1/p' Cargo.toml); do C+=(--config "profile.release.package.$p.opt-level=\"z\""); done
b(){ n=$1; shift; s=$(date +%s); nice env CARGO_PROFILE_RELEASE_OPT_LEVEL=z CARGO_PROFILE_RELEASE_LTO=fat cargo build --release --locked -q -p pirgano "${C[@]}" "$@" 2>$out/$n.log; rc=$?
 [ $rc = 0 ] && cp $CARGO_TARGET_DIR/release/pirgano $out/$n; echo "$n rc=$rc bytes=$(stat -c %s $out/$n) seg=$(( $(date +%s)-s ))" >> $out/tabla.txt; }
b z-todo; b z-todo-minimo --no-default-features; echo FIN2 >> $out/tabla.txt
