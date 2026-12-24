"""entrada.py MUESTRA.jsonl > lugares.jsonl   Catálogo -> entrada de `places-batch --sources`."""

import json
import sys
from pathlib import Path

from alcance import retencion


def leer_jsonl(ruta, *, omitir_vacias=False):
    """Los separadores Unicode dentro de cadenas JSON son parte del texto."""
    with Path(ruta).open(encoding="utf-8") as archivo:
        for linea in archivo:
            if omitir_vacias and not linea.strip():
                continue
            yield json.loads(linea)


def lugar(r):
    return {
        "id": r["id"],
        "name": r["nombre"],
        "country": r["pais"],
        "type": r["tipo"],
        **({"alcance": r["alcance"]} if r.get("alcance") else {}),
        **({"identidad_dudosa": True} if retencion(r) else {}),
        "lat": r["lat"],
        "lon": r["lon"],
        "locality": r.get("localidad") or "",
        "website": r.get("web_catalogo") or "",
        "wikidata": r.get("wikidata") or "",
        "osm": r.get("osm") or "",
        "aliases": r.get("alias") or {},
    }


if __name__ == "__main__":
    for fila in leer_jsonl(sys.argv[1], omitir_vacias=True):
        print(json.dumps(lugar(fila), ensure_ascii=False))
