"""Mide la auditoría con respuestas reales sobre casos sintéticos con solución.
  medir.py casos/desarrollo.jsonl RESPUESTAS.jsonl [repeticiones]
Usa el mismo mensaje, las mismas instrucciones y las mismas comprobaciones que el proceso.
Lo ya respondido no se vuelve a pedir si no cambian las instrucciones ni el caso."""

import hashlib
import json
import os
import sys
import threading
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timezone
from pathlib import Path

from auditoria import SIS, mensaje
from control import motivos, sanear, valida_revision
from dictamen import actividad, contexto_fuentes, prueba
from entrada import leer_jsonl


def montar(c, dia):
    # El identificador del caso revela la solución y no debe llegar al modelo.
    lugar = c["lugar"] | {"id": "caso", "aliases": {}}
    pags = [
        (
            {
                "n": n,
                "url": f"https://example.org/{n}",
                "titulo": p["titulo"],
                "fuente": p["fuente"],
                "leida": dia,
            },
            p["texto"],
        )
        for n, p in enumerate(c["paginas"], 1)
    ]
    items = {
        f"S{n}": [f["en"], f["es"], [f["cita"]]] for n, f in enumerate(c["frases"], 1)
    }
    crudas = [
        f"URL: {p['url']}\nFinal: {p['url']}\nTítulo: {p['titulo']}\nLeída: {dia}\nFuente: {p['fuente']}\n---\n{t}\n"
        for p, t in pags
    ]
    return lugar, {"label": lugar["name"]}, pags, items, crudas


def juzgar(c, v, dia):
    """Decisión del proceso sobre el lugar y cada frase: '' si se acepta."""
    lugar, ident, pags, items, _ = montar(c, dia)
    v = sanear(v, items)
    ctx = contexto_fuentes(lugar, pags, dia, ident)
    out = {
        "identidad": prueba(
            lugar,
            ident,
            v["identidad"],
            [t for _, t in pags],
            titulos=[p["titulo"] for p, _ in pags],
        )
    }
    for k in items:
        out[k] = "; ".join(motivos(v[k])) or actividad(v[k]["uso"], ctx, dia)
    return out


def main(casos, salida, veces=1):
    os.environ["FICHAS_REGISTRO"] = str(salida) + ".uso"
    from modelo import SinRespuesta, pide_json

    dia = datetime.now(timezone.utc).date().isoformat()
    casos = list(leer_jsonl(casos))
    hechas = {r["clave"]: r for r in leer_jsonl(salida)} if salida.exists() else {}

    cerrojo = threading.Lock()

    def uno(par):
        c, n = par
        lugar, ident, pags, items, crudas = montar(c, dia)
        m = mensaje(lugar, ident, items, crudas, dia)
        clave = hashlib.sha256(f"{SIS}{m}{n}".encode()).hexdigest()
        if clave in hechas:
            return c, hechas[clave]
        textos = [t for _, t in pags] + [p["titulo"] for p, _ in pags]
        try:
            v, reparo = pide_json(
                SIS,
                m,
                "high",
                "medir",
                f"{c['id']}#{n}",
                lambda v: valida_revision(v, items, textos),
            )
        except SinRespuesta:
            return c, None
        r = {"clave": clave, "id": c["id"], "vez": n, "dia": dia, "v": v}
        r["reparo"] = reparo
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
        j = juzgar(c, r["v"], r["dia"])
        esperado = {f"S{n}": f["vale"] for n, f in enumerate(c["frases"], 1)}
        if c["grupo"] == "identidad":
            esperado["identidad"] = c["identidad_vale"]
        for k, vale in esperado.items():
            grupo = "identidad" if k == "identidad" else "frase"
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
