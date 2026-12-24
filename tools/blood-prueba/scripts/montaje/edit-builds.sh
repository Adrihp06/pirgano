#!/bin/bash
# un cambio real de código (la marca de negrita / el límite de profundidad) y volver a compilar, 5 veces
export W=$HOME/.cache/pirgano-blood
exec 9>$HOME/.cache/pirgano-medicion.lock; flock 9
r(){ n=$1; shift; s=$(date +%s%N); "$@" >$W/cb.log 2>&1; rc=$?; e=$(date +%s%N); echo "$n rc=$rc $(( (e-s)/1000000 )) ms load $(cut -d' ' -f1 /proc/loadavg)"; }
rust(){ (cd $W/rsrc; CARGO_TARGET_DIR=$W/target-clean nice cargo build --offline -j8 "$@" --bin lector); }
blood(){ o=$1; shift; BLOOD_JOBS=8 SRC=$W/bsrc $W/b.sh $W/$o "$@"; }
rust --profile velocidad >/dev/null 2>&1; rust > /dev/null 2>&1; blood cb.out --opt 3 >/dev/null; blood cbdev.out --dev > /dev/null
for i in 1 2 3 4 5; do
 sed -i "s/T_B => emphasis(d, id, ctx, \"[^\"]*\"/T_B => emphasis(d, id, ctx, \"*$i*\"/" $W/bsrc/markdown.blood
 sed -i -E "s/\b51[0-9]\b/51$i/" $W/rsrc/src/page.rs
 r rust-edit rust --profile velocidad; r rustdev-edit rust; r blood-edit blood cb.out --opt 3; r blooddev-edit blood cbdev.out --dev
 echo "<body><b>x</b>" > $W/t1.html; $W/cb.out --selector body $W/t1.html
done; echo FIN
