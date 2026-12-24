#!/bin/bash
# compilación limpia y tras tocar un archivo; 3 vueltas
export W=$HOME/.cache/pirgano-blood; B=$HOME/orca/workspaces/pirgano/prueba-blood/tools/blood-prueba/fase2
exec 9>$HOME/.cache/pirgano-medicion.lock; flock 9
kids(){ for p in $(pgrep -P $1); do kids $p; done; echo $1; }
root=$(pgrep -of build-recorte2.sh); P=$(kids $root); kill -STOP $P; trap 'kill -CONT $P' EXIT
cp -r $B/blood $W/bsrc; cp -r $B/rust $W/rsrc
r(){ n=$1; shift; s=$(date +%s%N); "$@" >$W/cb.log 2>&1; rc=$?; e=$(date +%s%N); echo "$n $1 rc=$rc $(( (e-s)/1000000 )) ms load $(cut -d' ' -f1 /proc/loadavg)"; }
rust(){ (cd $W/rsrc; CARGO_TARGET_DIR=$W/target-clean nice cargo build --offline -j8 "$@" --bin lector); }
blood(){ BLOOD_JOBS=8 SRC=$W/bsrc $W/b.sh $W/cb.out "$@"; }
for i in 1 2 3; do
 rm -rf $W/target-clean; r rust-clean rust --profile velocidad; echo "// $i" >> $W/rsrc/src/main.rs; r rust-touch rust --profile velocidad
 rm -rf $W/target-clean; r rustdev-clean rust; echo "// $i" >> $W/rsrc/src/main.rs; r rustdev-touch rust
 rm -rf $W/home/.cache/blood/{objs,plan.key} $W/bsrc/.blood; r blood-clean blood --opt 3; echo "// $i" >> $W/bsrc/main.blood; r blood-touch blood --opt 3
 rm -rf $W/home/.cache/blood/{objs,plan.key} $W/bsrc/.blood; r blooddev-clean blood --dev; echo "// $i" >> $W/bsrc/main.blood; r blooddev-touch blood --dev
done; echo FIN
