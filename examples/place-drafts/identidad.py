"""Hueco de Pírgano 0.2.3 + PR 9: identidad a la que solo se llega por un alias y a más de 300 m del punto.
Pírgano no dice si casó el nombre o un alias; se compara el nombre pedido con todos los nombres de la entidad en Wikidata.
  identidad.py LUGARES FUENTES SALIDA.json   -> {id: {km, etiqueta}} de los lugares dudosos"""

import json
import math
import re
import sys
import time
import unicodedata
import urllib.parse
import urllib.request
from pathlib import Path

VACIAS = {
    "the",
    "of",
    "de",
    "del",
    "la",
    "le",
    "les",
    "los",
    "las",
    "el",
    "il",
    "lo",
    "i",
    "gli",
    "a",
    "da",
    "di",
    "du",
    "des",
    "der",
    "die",
    "das",
    "den",
    "dem",
    "und",
    "and",
    "et",
    "e",
    "y",
    "en",
    "in",
    "im",
    "am",
    "van",
    "het",
    "saint",
    "st",
    "san",
    "santa",
    "sankt",
}


def palabras(t):
    t = unicodedata.normalize("NFKD", t or "")
    t = (
        "".join(c for c in t if not unicodedata.combining(c))
        .casefold()
        .replace("ß", "ss")
    )
    return [w for w in re.findall(r"\w+", re.sub(r"['’]s\b", "", t)) if w not in VACIAS]


def casa(a, b):
    """El mismo nombre: iguales sin acentos, orden ni artículos, o todas las palabras de uno están en el otro."""
    x, y = set(palabras(a)), set(palabras(b))
    if not x or not y:
        return False
    return (
        x == y
        or (len(x) > 1 and x <= y)
        or (len(y) > 1 and y <= x)
        or "".join(palabras(a)) == "".join(palabras(b))
    )


def nombres(ids):
    N = {}
    for n in range(0, len(ids), 50):
        q = urllib.parse.urlencode(
            {
                "action": "wbgetentities",
                "ids": "|".join(ids[n : n + 50]),
                "props": "labels|aliases|sitelinks|claims",
                "format": "json",
                "maxlag": 5,
            }
        )
        for v in range(6):
            try:
                d = json.load(
                    urllib.request.urlopen(
                        urllib.request.Request(
                            "https://www.wikidata.org/w/api.php?" + q,
                            headers={"User-Agent": "research-fetch/1.0"},
                        ),
                        timeout=60,
                    )
                )
                if "entities" in d:
                    break
            except (OSError, ValueError) as e:
                d = {"error": str(e)}
            time.sleep(10 * (v + 1))
        if "entities" not in d:
            raise SystemExit(
                f"Wikidata no responde: {d}"
            )  # sin esto no se puede seguir: no se da por bueno
        for i, e in d["entities"].items():
            p = [
                c["mainsnak"]["datavalue"]["value"]
                for c in e.get("claims", {}).get("P625", [])
                if c["mainsnak"].get("datavalue")
            ]
            N[i] = (
                [x["value"] for x in e.get("labels", {}).values()]
                + [x["value"] for v in e.get("aliases", {}).values() for x in v]
                + [s["title"] for s in e.get("sitelinks", {}).values()],
                (p[0]["latitude"], p[0]["longitude"]) if p else None,
            )
        time.sleep(6.5)
    return N


def km(a, b, c, d):
    a, b, c, d = map(math.radians, (a, b, c, d))
    return 12742 * math.asin(
        math.sqrt(
            math.sin((c - a) / 2) ** 2
            + math.cos(a) * math.cos(c) * math.sin((d - b) / 2) ** 2
        )
    )


def dudosas(L, S):
    """Se mide contra el punto propio de la entidad (P625). `distance_km` de Pírgano no sirve: da 0 si el punto cae dentro del contorno de un vecino."""
    C = [
        (l, S[l["id"]]["identity"])
        for l in L
        if S.get(l["id"], {}).get("identity")
        and not l.get("wikidata")
        and not l.get("osm")
    ]
    C = [(l, i) for l, i in C if not casa(l["name"], i.get("label"))]
    N = nombres(sorted({i["wikidata"] for _, i in C if i.get("wikidata")}))
    D = {}
    for l, i in C:
        n, p = N.get(i.get("wikidata"), ([], None))
        if any(casa(l["name"], x) for x in n):
            continue
        d = (
            km(float(l["lat"]), float(l["lon"]), *p)
            if p
            else None
            if i.get("wikidata")
            else i.get("distance_km")
        )
        if d is None or d > 0.3:
            D[l["id"]] = {
                "km": d and round(d, 2),
                "etiqueta": i.get("label"),
                "entidad": i.get("wikidata"),
            }
    return D, len(C)


if __name__ == "__main__":
    S = {
        a["id"]: a
        for a in map(json.loads, Path(sys.argv[2]).read_text().splitlines())
        if a.get("id")
    }
    d, n = dudosas(
        [json.loads(l) for l in Path(sys.argv[1]).read_text().splitlines()], S
    )
    Path(sys.argv[3]).write_text(json.dumps(d, ensure_ascii=False))
    print(
        f"la etiqueta no es el nombre pedido: {n}; solo por alias y a más de 300 m o sin punto: {len(d)}"
    )
