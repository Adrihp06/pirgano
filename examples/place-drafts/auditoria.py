"""Una llamada por lugar: identidad, frases, avisos y uso actual, con todas sus páginas delante.
  auditoria.py CARPETA DIA [--reintentar]
Una respuesta inválida deja en duda su lugar o su frase y se vuelve a pedir al repetir el lote.
Una duda razonada solo se vuelve a pedir con --reintentar y hacen falta dos respuestas favorables."""

import hashlib
import json
import os
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from alcance import firma_auditoria
from control import motivos, sanear, valida_revision
from dictamen import actividad, contexto_fuentes, prueba

AQUI = Path(__file__).parent
SIS = (AQUI / "instrucciones/auditoria.txt").read_text()
SEGUNDO = (AQUI / "instrucciones/avisos.txt").read_text()


def mensaje(lugar, identidad, items, paginas, dia):
    return (
        json.dumps([lugar, identidad, items], ensure_ascii=False)
        + f"\nDía de la consulta: {dia}\n"
        + "\n".join(paginas)
    )


def dudas(v, lugar, identidad, pags, dia):
    """Claves cuya identidad o uso actual no quedan acreditados."""
    ctx = contexto_fuentes(lugar, pags, dia, identidad)
    out = set()
    for k, x in v.items():
        if "invalido" in x:
            out.add(k)
        elif k == "identidad":
            if prueba(
                lugar,
                identidad,
                x,
                [t for _, t in pags],
                titulos=[p.get("titulo") or "" for p, _ in pags],
            ):
                out.add(k)
        elif actividad(x["uso"], ctx, dia):
            out.add(k)
    return out


def juntar(a, b, duda_a):
    """De dos respuestas al mismo control se conserva la que pone un reparo."""
    return {k: a[k] if k in duda_a or motivos(a[k]) else b[k] for k in a}


def main(D, dia, reintentar=False):
    os.environ["FICHAS_REGISTRO"] = str(D / "audit-llamadas.jsonl")
    from modelo import SinRespuesta, pide_json

    A = D / "auditoria"
    A.mkdir(exist_ok=True)
    fallos = []

    def pregunta(r, items, m, textos):
        v, _ = pide_json(
            SIS,
            m,
            "high",
            "auditoria",
            r["id"],
            lambda v: valida_revision(v, items, textos),
        )
        v = sanear(v, items)
        avisos = {
            k: [v[k]["aviso_en"], v[k]["aviso_es"]]
            for k in items
            if k.startswith("P") and not motivos(v[k])
        }
        if not avisos or motivos(v["identidad"]):
            return v

        def formato(x):
            if (
                not isinstance(x, dict)
                or set(x) != set(avisos)
                or not all(isinstance(z, str) for z in x.values())
            ):
                return "faltan avisos"
            return ""

        revision, error = pide_json(
            SEGUNDO,
            json.dumps(avisos, ensure_ascii=False) + "\n" + m,
            "high",
            "revision-avisos",
            r["id"],
            formato,
        )
        for k in avisos:
            if error:
                v[k] = {"invalido": "segunda revisión inválida: " + error}
            else:
                v[k]["traduccion"] = revision[k]
        return v

    def audita(f):
        r = json.loads(f.read_text())
        items = {
            f"S{i}": [
                s["frase"],
                s["es"],
                [r["hechos"][h]["cita"] for h in s["hechos"]],
            ]
            for i, s in enumerate(r["en"]["frases"], 1)
        }
        items.update({f"P{i}": p for i, p in enumerate(r["practicos"], 1)})
        if not items:
            return
        crudas = [
            (p, (D / "paginas" / r["id"] / f"{p['n']}.md").read_text())
            for p in r["paginas"]
            if p["filtro"]["respuesta"] == "es del lugar"
        ]
        pags = [(p, t.split("\n---\n", 1)[1]) for p, t in crudas]
        textos = [t for _, t in pags] + [p.get("titulo") or "" for p, _ in pags]
        m = mensaje(r["lugar"], r["identidad"], items, [t for _, t in crudas], dia)
        contexto = firma_auditoria(r, D)
        h = hashlib.sha256((SIS + SEGUNDO + m + contexto).encode()).hexdigest()
        out = A / f.name
        previo = json.loads(out.read_text()) if out.exists() else {}
        previo = previo if previo.get("hash") == h else {}
        veces = 1
        if previo:
            antes = previo["resultado"]
            if not any("invalido" in x for x in antes.values()):
                if not reintentar or not dudas(
                    antes, r["lugar"], r["identidad"], pags, dia
                ):
                    return
                veces = 2
        v = pregunta(r, items, m, textos)
        if veces == 2:
            w = pregunta(r, items, m, textos)
            v = juntar(v, w, dudas(v, r["lugar"], r["identidad"], pags, dia))
        tmp = out.with_suffix(".partial")
        tmp.write_text(
            json.dumps(
                {
                    "hash": h,
                    "resultado": v,
                    "contexto": contexto,
                    "anteriores": previo.get("anteriores", [])
                    + ([previo["resultado"]] if previo else []),
                },
                ensure_ascii=False,
                indent=1,
            )
        )
        tmp.replace(out)
        malas = [k for k, x in v.items() if "invalido" in x]
        if malas:
            fallos.append(f"{r['id']}: control inválido en {', '.join(malas)}")
        print(r["lugar"]["name"], sum(bool(motivos(x)) for x in v.values()), flush=True)

    def uno(f):
        try:
            audita(f)
        except SinRespuesta as e:
            fallos.append(f"{f.stem}: {e}")

    with ThreadPoolExecutor(6) as pool:
        list(pool.map(uno, sorted((D / "lugares").glob("*.json"))))
    for x in fallos:
        print("PENDIENTE", x)
    return 75 if fallos else 0


if __name__ == "__main__":
    sys.exit(
        main(Path(sys.argv[1]).resolve(), sys.argv[2], "--reintentar" in sys.argv[3:])
    )
