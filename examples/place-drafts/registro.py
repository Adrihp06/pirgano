"""registro.py CARPETA   Una línea por lugar buscado: estado, motivo, fecha y fuentes miradas -> CARPETA/registro.jsonl"""

import collections
import json
import os
import sys
from pathlib import Path

from entrada import leer_jsonl

D = sys.argv[1]
S = {a["id"]: a for a in leer_jsonl(D + "/fuentes.jsonl") if a.get("id")}
E = {l["id"] for l in leer_jsonl(D + "/lugares.jsonl")}
X = (
    json.loads(Path(D + "/fallos.json").read_text())
    if os.path.exists(D + "/fallos.json")
    else {}
)
RED = {"robots_unavailable", "robots_timeout", "network", "timeout"}
BLOQ = {
    "robots_disallowed",
    "http_401",
    "http_403",
    "blocked",
    "js_or_empty",
    "javascript",
}


def de_red(c):
    return c in RED or c.startswith("http_5") or c == "http_429"


def estado(l):
    a = S.get(l["id"])
    f = f"{D}/lugares/{l['id']}.json"
    r = json.loads(Path(f).read_text()) if os.path.exists(f) else None
    if not a:
        return (
            "error técnico pendiente de reintento",
            "Pírgano no respondió",
            None,
            None,
        )
    c = [x.get("cause") or "" for x in a.get("failures") or []]
    red = (
        bool(a.get("retry"))
        or a["status"] == "error"
        or l["id"] in X
        or bool(r and r["sin_leer"])
        or (a["status"] == "no_site" and any(map(de_red, c)))
    )
    if a["status"] == "ambiguous":
        return "dudoso", "identidad ambigua", r, red
    if r and r.get("identidad_dudosa"):
        return (
            "dudoso",
            r["identidad_dudosa"]
            if isinstance(r["identidad_dudosa"], str)
            else "identidad dudosa heredada o por alias distante",
            r,
            red,
        )
    if r and (r["en"].get("frases") or r["practicos"]):
        return (
            "con ficha",
            "" if r["en"].get("frases") else "solo datos sueltos, sin texto",
            r,
            red,
        )
    if red:
        return (
            "error técnico pendiente de reintento",
            X.get(l["id"])
            or "no se leyó: "
            + (
                ", ".join((r or {}).get("sin_leer") or [])
                or ", ".join(sorted(filter(de_red, c)))
                or "registros caídos"
            ),
            r,
            red,
        )
    # Un sitio que no se pudo leer no dice nada sobre si hay información.
    sin_leer = {"blocked": "bloqueada", "technical_failure": "fallo técnico"}
    if web := sin_leer.get((a.get("search") or {}).get("site")):
        return "web sin leer", web, r, red
    if l["id"] not in E:
        return "sin redactar", "fuera de los elegidos para este lote", r, red
    if a["status"] == "none":
        return (
            "sin información",
            "no hay identidad en Wikidata ni OpenStreetMap",
            r,
            red,
        )
    if r and r["paginas"]:
        if all(s["filtro"]["respuesta"] != "es del lugar" for s in r["paginas"]):
            return "dudoso", "páginas de otro sitio", r, red
        return "sin información", "sin datos útiles", r, red
    return (
        "sin información",
        "web bloqueada"
        if BLOQ & set(c)
        else "la web dada ya no existe o no es del lugar"
        if set(c) - {"public_platform"}
        else "sin web",
        r,
        red,
    )


T = collections.Counter()
with open(D + "/registro.jsonl", "w") as o:
    for l in leer_jsonl(D + "/todos.jsonl"):
        e, m, r, red = estado(l)
        a = S.get(l["id"], {})
        T[e, m if e != "error técnico pendiente de reintento" else ""] += 1
        P = r["paginas"] if r else []
        fecha = max(
            [s["leida"] or "" for s in P]
            + [
                p.get("retrieved_at") or ""
                for p in (a.get("pages") or []) + (a.get("unproven_pages") or [])
            ],
            default="",
        ) or __import__("time").strftime(
            "%Y-%m-%dT%H:%M:%SZ",
            __import__("time").gmtime(os.path.getmtime(D + "/fuentes.jsonl")),
        )
        o.write(
            json.dumps(
                {
                    "id": l["id"],
                    "nombre": l["name"],
                    "tipo": l["type"],
                    "alcance": l.get("alcance", ""),
                    "estado": e,
                    "motivo": m,
                    "reintentar": bool(red),
                    "buscado": fecha[:10],
                    "busqueda": a.get("search") or {},
                    "identidad": (a.get("identity") or {}).get("wikidata")
                    or (a.get("identity") or {}).get("osm"),
                    "fuentes_miradas": [
                        {
                            "url": s["url"],
                            "tipo": s["fuente"],
                            "resultado": s["filtro"]["respuesta"],
                            "datos": len(s["hechos"]) + len(s["practicos"]),
                        }
                        for s in P
                    ]
                    + [
                        {
                            "url": x.get("url"),
                            "tipo": x.get("proposed_by"),
                            "resultado": x.get("cause"),
                        }
                        for x in a.get("failures") or []
                    ]
                    + [
                        {
                            "url": x.get("url"),
                            "tipo": x.get("proposed_by"),
                            "resultado": "no se leyó: identidad sin confirmar",
                        }
                        for x in (
                            a.get("candidates") or [] if not a.get("identity") else []
                        )
                    ]
                    + [
                        {"url": u, "tipo": "wikipedia", "resultado": "no se pudo leer"}
                        for u in (r or {}).get("sin_leer", [])
                    ],
                },
                ensure_ascii=False,
            )
            + "\n"
        )
print(
    "REGISTRO:",
    "; ".join(
        f"{e}{' (' + m + ')' if m else ''}: {n}" for (e, m), n in T.most_common()
    ),
)
