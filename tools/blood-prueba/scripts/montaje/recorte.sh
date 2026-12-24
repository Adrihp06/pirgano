#!/bin/bash
# Compila Pírgano con distintos perfiles y funciones. Uso: build-recorte.sh SALIDA
export W=$HOME/.cache/pirgano-blood; export LIBCLANG_PATH=$W/llvm/lib PATH=$W/py/bin:$PATH
export BINDGEN_EXTRA_CLANG_ARGS="-I$(gcc -print-file-name=include)" CARGO_BUILD_JOBS=5 CARGO_TARGET_DIR=$W/target
cd ~/orca/workspaces/pirgano/prueba-blood; out=$W/recorte2; mkdir -p $out
b(){ n=$1; shift; [ -f $out/$n ] && return; [ $(df --output=avail -BG / | tail -1 | tr -dc 0-9) -ge 60 ] || exit 3
 [ $(awk '/MemAvailable/{print int($2/1024)}' /proc/meminfo) -ge 3072 ] || exit 3
 s=$(date +%s); nice env "${E[@]}" cargo build --release --locked -q -p pirgano "$@" 2>$out/$n.log; rc=$?; e=$(date +%s)
 [ $rc = 0 ] && cp $CARGO_TARGET_DIR/release/pirgano $out/$n; echo "$n rc=$rc bytes=$(stat -c %s $out/$n 2>/dev/null) seg=$((e-s))" | tee -a $out/tabla.txt; }
S=(--no-default-features --features)
E=(X=1);                                                   b base
Z=(CARGO_PROFILE_RELEASE_OPT_LEVEL=z CARGO_PROFILE_RELEASE_LTO=fat)
E=(CARGO_PROFILE_RELEASE_LTO=fat);                         b s-fat
E=("${Z[@]}");                                             b z-fat
E=("${Z[@]}");                                             b z-fat-sin-impersonate "${S[@]}" web-engines,scrape
E=("${Z[@]}");                                             b z-fat-minimo --no-default-features
E=(X=1);                                                   b base-full --features full
echo FIN | tee -a $out/tabla.txt
