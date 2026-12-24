"""entrada.py MUESTRA.jsonl > lugares.jsonl   Catálogo -> entrada de `places-batch --sources`."""

import json
import sys
from pathlib import Path


def lugar(r):
    return {
        "id": r["id"],
        "name": r["nombre"],
        "country": r["pais"],
        "type": r["tipo"],
        "lat": r["lat"],
        "lon": r["lon"],
        "locality": r.get("localidad") or "",
        "website": r.get("web_catalogo") or "",
        "wikidata": r.get("wikidata") or "",
        "osm": r.get("osm") or "",
        "aliases": r.get("alias") or {},
    }


if __name__ == "__main__":
    for l in Path(sys.argv[1]).read_text().splitlines():
        if l.strip():
            print(json.dumps(lugar(json.loads(l)), ensure_ascii=False))
