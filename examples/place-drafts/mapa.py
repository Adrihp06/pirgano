"""Terreno, calles y contornos de cada lugar, para contrastar medidas y límites sin leer más webs.
La altitud sale del modelo Copernicus que sirve Open-Meteo. Lo demás, de OpenStreetMap.
  mapa.py LUGARES FUENTES EJEMPLO.toml SALIDA.json   -> {id: {altitud, cota, calles, medidas, municipio}}"""

import json
import math
import os
import re
import sys
import time
import urllib.parse
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import tomllib

from entrada import leer_jsonl

TERRENO = "https://api.open-meteo.com/v1/elevation?"
# El terreno solo sirve para contrastar alturas.
RESPALDO = os.environ.get("FICHAS_RESPALDO", "0") == "1"
CALLES = 300  # m alrededor del punto
PASO = 150  # m del punto a las otras cuatro muestras del terreno
JUNTOS = 10


def pide(url, datos=None):
    for v in range(4):
        try:
            with urllib.request.urlopen(
                urllib.request.Request(
                    url,
                    data=urllib.parse.urlencode(datos).encode() if datos else None,
                    headers={"User-Agent": "research-fetch/1.0"},
                ),
                timeout=100,
            ) as r:
                return json.load(r)
        except (OSError, ValueError):
            time.sleep(5 * (v + 1))
    return None


def metros(p, q):
    """Distancia plana entre dos puntos cercanos."""
    x = (q[1] - p[1]) * math.cos(math.radians(p[0]))
    return 111_195 * math.hypot(x, q[0] - p[0])


def medir(elementos):
    """Contorno o recorrido de la entidad en el mapa, en metros y hectáreas."""
    m = {}
    for e in elementos:
        tramos = [
            [(p["lat"], p["lon"]) for p in g if p]
            for g in (
                [e["geometry"]]
                if e.get("geometry")
                else [x["geometry"] for x in e.get("members", []) if x.get("geometry")]
            )
        ]
        tramos = [t for t in tramos if len(t) > 1]
        if not tramos:
            continue
        cerrado = tramos[0][0] == tramos[0][-1] or e["type"] == "relation"
        lineal = {"waterway", "route"} & set(e.get("tags", {}))
        puntos = [p for t in tramos for p in t][:: max(1, sum(map(len, tramos)) // 300)]
        if lineal or not cerrado:
            m["recorrido_m"] = round(
                sum(metros(a, b) for t in tramos for a, b in zip(t, t[1:]))
            )
            continue
        m["largo_m"] = round(max(metros(a, b) for a in puntos for b in puntos))
        if len(tramos) == 1:
            k = math.cos(math.radians(puntos[0][0]))
            t = [(la * 111_195, lo * 111_195 * k) for la, lo in tramos[0]]
            m["area_ha"] = round(
                abs(sum(a[0] * b[1] - b[0] * a[1] for a, b in zip(t, t[1:]))) / 2e4, 2
            )
    return m


def cota(elementos):
    for e in elementos:
        if z := re.match(r"\d+(?:\.\d+)?", e.get("tags", {}).get("ele", "")):
            return round(float(z[0]))
    return None


def osm(grupo, servidor):
    """Calles y entidades de varios lugares en una sola consulta."""
    q = "[out:json][timeout:90];"
    for l, i in grupo:
        q += (
            f"way(around:{CALLES},{float(l['lat'])},{float(l['lon'])})[highway][name];"
            f'make calles lugar="{l["id"]}",nombres=set(t["name"]);out;'
        )
        q += (
            f"is_in({float(l['lat'])},{float(l['lon'])})->.a;"
            'area.a[boundary=administrative][admin_level~"^([6-9]|10)$"]->.a;'
            f'foreach.a(convert municipio lugar="{l["id"]}",nivel=t["admin_level"],'
            'nombres=t["name"]+";"+t["name:en"]+";"+t["name:es"]+";"+t["alt_name"];out;);'
        )
        if i.get("wikidata"):
            q += f'nwr[wikidata="{i["wikidata"]}"];out geom;'
    d = pide(servidor, {"data": q})
    if d is None:
        return None
    zonas = {l["id"]: [] for l, _ in grupo}
    out = {l["id"]: {"calles": [], "_q": i.get("wikidata"), "_e": []} for l, i in grupo}
    for e in d.get("elements", []):
        t = e.get("tags", {})
        if e["type"] == "calles":
            out[t["lugar"]]["calles"] = sorted(filter(None, t["nombres"].split(";")))
        elif e["type"] == "municipio":
            zonas[t["lugar"]].append((int(t["nivel"]), t["nombres"].split(";")))
        else:
            for x in out.values():
                if x["_q"] and x["_q"] == t.get("wikidata"):
                    x["_e"].append(e)
    for k, x in out.items():
        # El nivel 6 suele ser una provincia: solo sirve si no hay nada menor.
        z = [n for v, n in zonas[k] if v > 6] or [n for _, n in zonas[k]]
        x["municipio"] = sorted({n.strip() for v in z for n in v if n.strip()})
        del x["_q"]
        e = x.pop("_e")
        x["medidas"], x["cota"] = medir(e), cota(e)
    return out


def terreno(grupo):
    puntos = []
    for l, _ in grupo:
        la, lo = float(l["lat"]), float(l["lon"])
        d = PASO / 111_195
        e = d / max(0.2, math.cos(math.radians(la)))
        for a, b in ((0, 0), (1, 0), (-1, 0), (0, 1), (0, -1)):
            puntos.append((la + a * d, lo + b * e))
    d = pide(
        TERRENO
        + urllib.parse.urlencode(
            {
                "latitude": ",".join(f"{p[0]:.5f}" for p in puntos),
                "longitude": ",".join(f"{p[1]:.5f}" for p in puntos),
            },
            safe=",",
        )
    )
    if not d or len(d.get("elevation", [])) != len(puntos):
        return None
    return {
        l["id"]: {
            "altitud": [
                round(min(d["elevation"][5 * n : 5 * n + 5])),
                round(max(d["elevation"][5 * n : 5 * n + 5])),
            ]
        }
        for n, (l, _) in enumerate(grupo)
    }


def main(lugares, fuentes, configuracion, salida):
    S = {a["id"]: a for a in leer_jsonl(fuentes) if a.get("id")}
    servidor = tomllib.loads(Path(configuracion).read_text())["places_batch"][
        "overpass_url"
    ]
    L = [
        (l, i)
        for l in leer_jsonl(lugares)
        if re.fullmatch(
            r"Q\d+",
            (i := S.get(l["id"], {}).get("identity") or {}).get("wikidata") or "",
        )
        or i.get("osm")
        or S.get(l["id"], {}).get("pages")
        or S.get(l["id"], {}).get("unproven_pages")
    ]
    grupos = [L[n : n + 20] for n in range(0, len(L), 20)]
    lotes = [L[n : n + JUNTOS] for n in range(0, len(L), JUNTOS)]
    M = {l["id"]: {} for l, _ in L}
    faltan = 0
    with ThreadPoolExecutor(3) as pool:
        for r in [
            *pool.map(terreno, grupos if RESPALDO else []),
            *pool.map(lambda g: osm(g, servidor), lotes),
        ]:
            if r is None:
                faltan += 1
            for k, x in (r or {}).items():
                M[k] |= x
    Path(salida).write_text(json.dumps(M, ensure_ascii=False, indent=1))
    print(f"terreno y mapa: {len(M)} lugares; consultas sin respuesta: {faltan}")


if __name__ == "__main__":
    main(*sys.argv[1:])
