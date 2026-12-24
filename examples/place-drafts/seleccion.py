"""Selecciona antes de buscar y comprueba la entrada al reanudar."""

import itertools
import json
import re
import sys
from pathlib import Path

from entrada import lugar


def seleccion(stream, n):
    if n < 1:
        raise ValueError("N debe ser positivo")
    rows = [
        lugar(json.loads(line))
        for line in itertools.islice((x for x in stream if x.strip()), n)
    ]
    ids = {r["id"] for r in rows}
    if len(ids) != n or not all(
        isinstance(k, str) and re.fullmatch("[A-Za-z0-9_-]+", k) for k in ids
    ):
        raise ValueError("Se necesitan N filas con id seguro y único")
    return "".join(json.dumps(r, ensure_ascii=False) + "\n" for r in rows)


if __name__ == "__main__":
    with open(sys.argv[1]) as f:
        content = seleccion(f, int(sys.argv[3]))
    for name in ["todos.jsonl", "lugares.jsonl"]:
        path = Path(sys.argv[2]) / name
        if path.exists() and path.read_text() != content:
            raise SystemExit("El directorio ya contiene otra selección")
        path.write_text(content)
