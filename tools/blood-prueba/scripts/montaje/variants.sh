W=$HOME/.cache/pirgano-blood; B=$(git rev-parse --show-toplevel)/tools/blood-prueba/fase2
export T=$W/build-times.txt; : > $T
t() { n=$1; shift; s=$(date +%s.%N); /usr/bin/env bash -c 'time "$@"' _ "$@" > $W/bt.$n 2>&1; echo "$n rc=$? $(grep -E '^(real|user)' $W/bt.$n | tr '\n\t' '  ')" >> $T; }
mkdir -p $W/v
cd $B/rust
CARGO_TARGET_DIR=$W/target-pp t rust-pirgano nice cargo build -j5 --profile pirgano --bin lector; cp $W/target-pp/pirgano/lector $W/v/rust-pirgano
CARGO_TARGET_DIR=$W/target-sz t rust-size nice cargo build -j5 --profile tamano --bin lector
cp $W/target-sz/tamano/lector $W/v/rust-size
RUSTFLAGS="-C target-cpu=x86-64-v3" CARGO_TARGET_DIR=$W/target-v3 t rust-v3 nice cargo build -j5 --profile velocidad --bin lector
cp $W/target-v3/velocidad/lector $W/v/rust-v3
CARGO_TARGET_DIR=$W/target-arz t arena-size nice cargo build -j5 --profile tamano --features arena --bin lector
cp $W/target-arz/tamano/lector $W/v/arena-size
RUSTFLAGS="-C target-cpu=x86-64-v3" CARGO_TARGET_DIR=$W/target-arv3 t arena-v3 nice cargo build -j5 --profile velocidad --features arena --bin lector
cp $W/target-arv3/velocidad/lector $W/v/arena-v3
CARGO_TARGET_DIR=$W/target-f2 cargo build -q -j5 --profile velocidad --bin lector; CARGO_TARGET_DIR=$W/target-ar cargo build -q -j5 --profile velocidad --features arena --bin lector; cp $W/target-f2/velocidad/lector $W/v/rust-speed; cp $W/target-ar/velocidad/lector $W/v/arena-speed
t blood-3 $W/b.sh $W/v/blood-3 --opt 3

t blood-z $W/b.sh $W/v/blood-z --opt z

BLOOD_CPU=generic t blood-generic $W/b.sh $W/v/blood-generic --opt 3
t blood-dev $W/b.sh $W/v/blood-dev --dev

ls -l $W/v >> $T; echo FIN >> $T
