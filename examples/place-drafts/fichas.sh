#!/usr/bin/env bash
# fichas.sh [--reintentar] catálogo.jsonl salida número [configuración.toml]
# Termina con 0 si está completo, con 75 si el resultado sirve pero falta alguna respuesta y conviene repetir.
set -euo pipefail
umask 077
export TMPDIR="${XDG_CACHE_HOME:-$HOME/.cache}/place-drafts/tmp"
mkdir -p "$TMPDIR"
export PYTHONDONTWRITEBYTECODE=1
P=$(dirname "$(realpath "$0")")
if [[ "$1" == "--reproducir" ]]; then exec python3 "$P/reproducir.py" "$2" "$3" "$4"; fi
reintentar=()
if [[ "$1" == "--reintentar" ]]; then reintentar=(--reintentar); shift; fi
D=$(realpath -m "$2")
cfg=$(realpath "${4:-$P/ejemplo.toml}")
bin=$(command -v "${PIRGANO:-pirgano}")
: "${FICHAS_MODELO:?Indica proveedor/modelo}"
command -v "${FICHAS_PI:-pi}" >/dev/null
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
# El día del lote es el de sus fuentes. Con las fuentes completas ya no cambia al reanudar.
if [[ ! -f "$D/dia" || ! -f "$D/fuentes.listas" ]]; then
  date -u -r "$D/fuentes.jsonl" +%F > "$D/dia.partial"
  mv "$D/dia.partial" "$D/dia"
fi
dia=$(<"$D/dia")
if [[ ! -f "$D/dudosas.json" || ! -f "$D/fuentes.listas" ]]; then
  python3 "$P/identidad.py" "$D/todos.jsonl" "$D/fuentes.jsonl" "$D/dudosas.partial"
  mv "$D/dudosas.partial" "$D/dudosas.json"
fi
if [[ ! -f "$D/articulos.json" || ! -f "$D/fuentes.listas" ]]; then
  python3 "$P/idiomas.py" "$D/fuentes.jsonl" "$D/articulos.partial" "$D/entidades.json"
  # Con qué contrastar lo que dice Wikipedia: lo que citan sus artículos, el terreno y el mapa.
  notas=
  if [[ "${FICHAS_RESPALDO:-0}" == 1 ]]; then
    python3 "$P/referencias.py" "$D/articulos.partial" "$D/referencias.json" & notas=$!
  fi
  python3 "$P/mapa.py" "$D/lugares.jsonl" "$D/fuentes.jsonl" "$cfg" "$D/mapa.json"
  if [[ -n "$notas" ]]; then wait "$notas"; fi
  mv "$D/articulos.partial" "$D/articulos.json"
fi
faltan=0
paso() { # Una respuesta pendiente no detiene los demás lugares.
  local rc=0
  "$@" || rc=$?
  if ((rc == 75)); then faltan=75; elif ((rc)); then exit "$rc"; fi
}
paso python3 "$P/piloto.py" "$D/lugares.jsonl" "$D" --fuentes "$D/fuentes.jsonl" --pirgano "$bin" --config "$cfg"
python3 "$P/registro.py" "$D"
paso python3 "$P/auditoria.py" "$D" "$dia" "${reintentar[@]}"
python3 "$P/depura.py" "$D" "$dia"
paso python3 "$P/ordinario.py" "$D" "$dia"
exit "$faltan"
