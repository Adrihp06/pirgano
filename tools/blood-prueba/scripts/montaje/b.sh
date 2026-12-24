#!/bin/bash
# compila el lector: b.sh SALIDA [opciones]
. ~/.cache/pirgano-blood/env.sh; export HOME=$W/home BLOOD_JOBS=8
cd ${SRC:-$(git rev-parse --show-toplevel)/tools/blood-prueba/fase2/blood}
out=$1; shift
nice blood build -o $out "$@" 2>&1
