"""Mide la auditoría con respuestas reales sobre casos sintéticos con solución.
  medir.py casos/desarrollo.jsonl RESPUESTAS.jsonl [repeticiones]
Usa el mismo mensaje, las mismas instrucciones y las mismas comprobaciones que el proceso.
Lo ya respondido no se vuelve a pedir si no cambian las instrucciones ni el caso."""

import hashlib
import json
import os
import re
import sys
import threading
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from datetime import date, datetime, timezone
from pathlib import Path

import respaldo
from auditoria import (
    ARREGLO,
    NIVEL,
    SEGUNDO,
    SIS,
    auditar,
    completar,
    defectos,
    mensaje,
)
from control import contradichas
from dictamen import aviso_tipo, conocidos, contexto_fuentes, prueba
from entrada import leer_jsonl


def montar(c, dia):
    # El identificador del caso revela la solución y no debe llegar al modelo.
    lugar = {"aliases": {}} | c["lugar"] | {"id": "caso"}
    pags = [
        (
            {
                "n": n,
                "url": p.get("url") or f"https://example.org/{n}",
                "titulo": p["titulo"],
                "fuente": p["fuente"],
                "leida": dia,
            },
            p["texto"],
        )
        for n, p in enumerate(c["paginas"], 1)
        if p["fuente"] != "independiente"
    ]
    items = {
        f"S{n}": [f["en"], f["es"], [f["cita"]]] for n, f in enumerate(c["frases"], 1)
    }
    for n, a in enumerate(c.get("avisos", []), 1):
        pag = next(p for p, t in pags if a["cita"] in t)
        items[f"P{n}"] = {
            k: x for k, x in a.items() if k not in ("vale", "debe", "no_debe")
        } | {
            "url": pag["url"],
            "fuente": pag["fuente"],
            "consultado": dia,
        }
    ident = {"label": lugar["name"], "distance_km": 0} | c.get("identidad", {})
    crudas = [
        f"URL: {p['url']}\nFinal: {p['url']}\nTítulo: {p['titulo']}\nLeída: {dia}\nFuente: {p['fuente']}\n---\n{t}\n"
        for p, t in pags
    ]
    return lugar, ident, pags, items, crudas


def contrastar(c, lugar, ident, pags, items, etapa):
    """El mismo contraste que hace el proceso con lo que solo da Wikipedia. {clave: lo que queda}"""
    from modelo import pide_json

    wiki = [t for p, t in pags if p["fuente"] == "wikipedia"]
    propias = [
        (p["url"], p["titulo"], t) for p, t in pags if p["fuente"] != "wikipedia"
    ]
    hechos = {
        k: {"afirmacion": x[0], "cita": x[2][0]}
        for k, x in items.items()
        if k.startswith("S") and not any(x[2][0] in t for _, _, t in propias)
    }
    if not hechos or not respaldo.ACTIVO:
        return {}
    fuera = [
        (p["url"], p["titulo"], p["texto"])
        for p in c["paginas"]
        if p["fuente"] == "independiente"
    ]
    return respaldo.contrastar(
        lugar | {"id": etapa},
        hechos,
        propias,
        fuera,
        c.get("mapa", {}),
        c.get("datos", []),
        wiki,
        conocidos(lugar, ident),
        "low",
        pide_json,
    )


def juzgar(c, r):
    """Decisión del proceso sobre el lugar y cada texto: '' si se acepta."""
    dia = r["dia"]
    lugar, ident, pags, items, _ = montar(c, dia)
    items |= r["items"]
    v = r["v"]
    ctx = contexto_fuentes(lugar, pags, dia, ident)
    out = {
        "identidad": prueba(
            lugar,
            ident,
            v["identidad"],
            [t for _, t in pags],
            titulos=[p["titulo"] for p, _ in pags],
            urls=[p["url"] for p, _ in pags],
        )
    }
    for k, x in items.items():
        fuera = r["respaldo"].get(k)
        if (
            fuera
            and any(not z["apoyo"] for z in fuera["riesgo"])
            or (fuera and fuera.get("fallo"))
        ):
            out[k] = f"solo Wikipedia; queda: {fuera['resto']}"
        else:
            out[k] = "; ".join(defectos(k, x, v[k], ctx, date.fromisoformat(dia)))
    vivas = {k for k in items if not out[k]}
    out |= contradichas(v["borrador"], vivas)
    out["tipo"] = aviso_tipo(lugar, v["identidad"])
    out["omisiones"] = [
        o for o in v["borrador"].get("omisiones", []) if not o.get("reparo")
    ]
    out["textos"] = {
        k: v[k].get("aviso_en", "") if k.startswith("P") else x[0]
        for k, x in items.items()
    }
    return out


def main(casos, salida, veces=1):
    os.environ["FICHAS_REGISTRO"] = str(salida) + ".uso"
    from modelo import SinRespuesta

    dia = datetime.now(timezone.utc).date().isoformat()
    casos = list(leer_jsonl(casos))
    hechas = {r["clave"]: r for r in leer_jsonl(salida)} if salida.exists() else {}

    cerrojo = threading.Lock()

    def uno(par):
        c, n = par
        lugar, ident, pags, items, crudas = montar(c, dia)
        m = mensaje(lugar, ident, items, crudas, dia)
        clave = hashlib.sha256(
            f"{SIS}{SEGUNDO}{ARREGLO}{respaldo.SIS}{respaldo.ACTIVO}{m}{n}{NIVEL}".encode()
        ).hexdigest()
        if clave in hechas:
            return c, hechas[clave]
        textos = [t for _, t in pags] + [p["titulo"] for p, _ in pags]
        try:
            etapa = f"{c['id']}#{n}"
            apoyos = contrastar(c, lugar, ident, pags, items, etapa)
            for k, x in apoyos.items():
                items[k][2] += [z["apoyo"] for z in x["riesgo"] if z["apoyo"]]
            v = auditar(lugar, ident, items, crudas, dia, textos, "medir", etapa)
            v = completar(
                v,
                lugar,
                ident,
                items,
                crudas,
                pags,
                date.fromisoformat(dia),
                "medir",
                etapa,
            )
        except SinRespuesta:
            return c, None
        r = {"clave": clave, "id": c["id"], "vez": n, "dia": dia, "v": v}
        r |= {"items": items, "respaldo": apoyos}
        with cerrojo, salida.open("a") as f:  # Se puede cortar y repetir.
            print(json.dumps(r, ensure_ascii=False), file=f)
        return c, r

    with ThreadPoolExecutor(6) as pool:
        filas = list(pool.map(uno, [(c, n) for n in range(veces) for c in casos]))
    cuenta = Counter()
    for c, r in filas:
        if not r:
            cuenta["sin respuesta"] += 1
            continue
        j = juzgar(c, r)
        esperado = {f"S{n}": f["vale"] for n, f in enumerate(c["frases"], 1)}
        esperado |= {f"P{n}": a["vale"] for n, a in enumerate(c.get("avisos", []), 1)}
        if c["grupo"] != "actividad":
            esperado["identidad"] = c["identidad_vale"]
        if "aviso_tipo" in c and c["identidad_vale"]:
            bien = bool(j["tipo"]) == c["aviso_tipo"]
            cuenta["tipo", c["aviso_tipo"], "acierto" if bien else "FALLO"] += 1
            if not bien:
                print("TIPO", c["id"], j["tipo"][:120])
        if "omision" in c and c["identidad_vale"]:
            citas = [o["cita"] for o in j["omisiones"]]
            bien = any(c["omision"] in q for q in citas) if c["omision"] else not citas
            cuenta["omisión", bool(c["omision"]), "acierto" if bien else "FALLO"] += 1
            if not bien:
                print("OMISIÓN", c["id"], repr(c["omision"]), citas)
        textos = {f"S{n}": f for n, f in enumerate(c["frases"], 1)}
        textos |= {f"P{n}": a for n, a in enumerate(c.get("avisos", []), 1)}
        for k, f in textos.items():
            t = j["textos"][k]
            if (
                f["vale"]
                and not j[k]
                and (
                    (f.get("debe") and not re.search(f["debe"], t, re.DOTALL))
                    or (f.get("no_debe") and re.search(f["no_debe"], t))
                )
            ):
                cuenta["sale incompleta"] += 1
                print("INCOMPLETA", c["id"], k, t[:200])
        for k, vale in esperado.items():
            grupo = {"i": "identidad", "S": "frase", "P": "aviso"}[k[0]]
            bien = vale == (not j[k])
            que = (
                "acierto" if bien else "correcta perdida" if vale else "FALSA ACEPTADA"
            )
            cuenta[grupo, vale, que] += 1
            if not bien:
                print(que, c["id"], r["vez"], c["lugar"]["name"], k, j[k][:160])
    for k, n in sorted(cuenta.items(), key=str):
        print(n, k)


if __name__ == "__main__":
    main(Path(sys.argv[1]), Path(sys.argv[2]), int((sys.argv + ["1"])[3]))
