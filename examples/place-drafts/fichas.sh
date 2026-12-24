#!/usr/bin/env bash
# fichas.sh catálogo.jsonl salida número [configuración.toml]
set -euo pipefail
umask 077
export TMPDIR="${XDG_CACHE_HOME:-$HOME/.cache}/place-drafts/tmp"
mkdir -p "$TMPDIR"
export PYTHONDONTWRITEBYTECODE=1
P=$(dirname "$(realpath "$0")")
if [[ "$1" == "--reproducir" ]]; then exec python3 "$P/reproducir.py" "$2" "$3" "$4"; fi
D=$(realpath -m "$2")
cfg=$(realpath "${4:-$P/ejemplo.toml}")
bin=$(command -v "${PIRGANO:-pirgano}")
: "${FICHAS_MODELO:?Indica proveedor/modelo}"
command -v "${FICHAS_PI:-pi-vanilla}" >/dev/null
mkdir -p "$D"
python3 "$P/seleccion.py" "$1" "$D" "$3"
if [[ -f "$D/fuentes.listas" ]]; then
  (cd "$D" && sha256sum --quiet -c fuentes.listas)
else
  for intento in 1 2 3; do
    "$bin" -c "$cfg" places-batch --sources --output "$D/fuentes.jsonl" < "$D/todos.jsonl"
    if python3 - "$D/fuentes.jsonl" "$D/todos.jsonl" <<'PY'
import json, sys
rows = {r['id']: r for r in map(json.loads, open(sys.argv[1])) if r.get('id')}
ids = {r['id'] for r in map(json.loads, open(sys.argv[2]))}
sys.exit(ids != rows.keys() or any(r.get('retry') for r in rows.values()))
PY
    then
      (cd "$D" && sha256sum fuentes.jsonl todos.jsonl > fuentes.partial && mv fuentes.partial fuentes.listas)
      break
    fi
  done
fi
python3 "$P/identidad.py" "$D/todos.jsonl" "$D/fuentes.jsonl" "$D/dudosas.json"
rc=0
python3 "$P/piloto.py" "$D/lugares.jsonl" "$D" --fuentes "$D/fuentes.jsonl" --pirgano "$bin" --config "$cfg" || rc=$?
python3 "$P/registro.py" "$D"
if ((rc)); then exit "$rc"; fi
python3 "$P/auditoria.py" "$D"
python3 "$P/depura.py" "$D"
python3 "$P/ordinario.py" "$D"
