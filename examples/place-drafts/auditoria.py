"""Identidad, frases, avisos y uso actual de cada lugar, con todas sus páginas delante.
Las frases van en una llamada y los avisos en otras, de pocos en pocos.
  auditoria.py CARPETA DIA [--reintentar]
Una respuesta inválida deja en duda su lugar o su frase y se vuelve a pedir al repetir el lote.
Una duda razonada solo se vuelve a pedir con --reintentar y hacen falta dos respuestas favorables."""

import hashlib
import json
import os
import re
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from alcance import firma_auditoria
from control import (
    CONTROLES,
    contradichas,
    motivos,
    omision,
    sanear,
    valida_revision,
)
from dictamen import actividad, contexto_fuentes, prueba

AQUI = Path(__file__).parent
SIS = (AQUI / "instrucciones/auditoria.txt").read_text()
NIVEL = os.environ.get("FICHAS_AUDITORIA", "low")
JUNTOS = 5  # avisos por llamada
SEGUNDO = (AQUI / "instrucciones/avisos.txt").read_text()


def partes(texto):
    """{sección: instrucciones}. Lo que va antes de la primera marca es la entrada común."""
    trozos = re.split(r"^\[(\w+)\]\n", texto, flags=re.MULTILINE)
    return {"": trozos[0]} | dict(zip(trozos[1::2], trozos[2::2]))


SECCIONES = partes(SIS)


def mensaje(lugar, identidad, items, paginas, dia, aparte=None):
    return (
        json.dumps([lugar, identidad, items], ensure_ascii=False)
        + (
            "\nAvisos de la misma ficha, que se comprueban aparte: "
            + json.dumps(aparte, ensure_ascii=False)
            if aparte
            else ""
        )
        + f"\nDía de la consulta: {dia}\n"
        + "\n".join(paginas)
    )


def auditar(lugar, identidad, items, paginas, dia, textos, etapa, ident):
    """Respuesta completa del modelo a todos los controles, pedida por partes."""
    from modelo import Agotada, pide_json

    frases = [k for k in items if k.startswith("S")]
    avisos = [k for k in items if k.startswith("P")]
    aparte = {k: [items[k].get("que"), items[k].get("valor")] for k in avisos}

    def pide(claves, controles):
        tipo = "avisos" if claves and claves[0] in avisos else "frases"
        secciones = ["", *controles[:1], *([tipo, "uso"] if claves else [])]
        sis = "".join(SECCIONES[s] for s in [*secciones, *controles[1:]])
        m = mensaje(
            lugar,
            identidad,
            {k: items[k] for k in claves},
            paginas,
            dia,
            aparte if controles else None,
        )
        piden = [*controles, *claves]
        try:
            v, _ = pide_json(
                sis,
                m,
                NIVEL,
                etapa,
                ident,
                lambda v: valida_revision(v, items, textos, piden),
                rescate=len(claves) < 2,
            )
        except Agotada:
            # Con menos que decidir llega a contestar. Sin razonar contestaría peor.
            mitad = len(claves) // 2
            return pide(claves[:mitad], controles) | pide(claves[mitad:], ())
        return {k: x for k, x in v.items() if k in piden} if isinstance(v, dict) else {}

    grupos = [(frases, CONTROLES)] + [
        (avisos[i : i + JUNTOS], ()) for i in range(0, len(avisos), JUNTOS)
    ]
    with ThreadPoolExecutor(len(grupos)) as pool:
        v = {}
        for x in pool.map(lambda g: pide(*g), grupos):
            v |= x
    return sanear(v, items)


def dudas(v, lugar, identidad, pags, dia):
    """Claves cuya identidad o uso actual no quedan acreditados."""
    ctx = contexto_fuentes(lugar, pags, dia, identidad)
    out = set()
    for k, x in v.items():
        if "invalido" in x:
            out.add(k)
        elif k == "borrador":
            out |= set(contradichas(x, set(v)))
        elif k == "identidad":
            if prueba(
                lugar,
                identidad,
                x,
                [t for _, t in pags],
                titulos=[p.get("titulo") or "" for p, _ in pags],
                urls=[p["url"] for p, _ in pags],
            ):
                out.add(k)
        elif actividad(x["uso"], ctx, dia):
            out.add(k)
    return out


def juntar(a, b, duda_a):
    """De dos respuestas al mismo control se conserva la que pone un reparo."""
    return {
        k: {c: a[k][c] + b[k][c] for c in a[k]}
        if k == "borrador" and "invalido" not in a[k] and "invalido" not in b[k]
        else a[k]
        if k in duda_a or motivos(a[k])
        else b[k]
        for k in a
    }


def main(D, dia, reintentar=False):
    os.environ["FICHAS_REGISTRO"] = str(D / "audit-llamadas.jsonl")
    from modelo import SinRespuesta, pide_json

    A = D / "auditoria"
    A.mkdir(exist_ok=True)
    fallos = []

    def pregunta(r, items, m, crudas, textos):
        v = auditar(
            r["lugar"],
            r["identidad"],
            items,
            crudas,
            dia,
            textos,
            "auditoria",
            r["id"],
        )
        avisos = {
            k: [v[k]["aviso_en"], v[k]["aviso_es"]]
            for k in items
            if k.startswith("P") and not motivos(v[k])
        }
        # Lo que falta se escribe aquí por primera vez y pasa por la misma segunda lectura.
        faltan = [
            z
            for o in v["borrador"].get("omisiones", [])[:2]
            if (z := omision(o, textos))
        ]
        if "invalido" not in v["borrador"]:
            v["borrador"]["omisiones"] = faltan
        avisos |= {
            f"O{n}": [o["en"], o["es"], o["cita"]] for n, o in enumerate(faltan, 1)
        }
        # Una frase buena con la traducción mal se corrige y pasa también por ella.
        for k in items:
            x = v[k]
            if not k.startswith("S") or "invalido" in x:
                continue
            fijo, x["arreglo_es"] = x["arreglo_es"].strip(), ""
            if fijo and motivos(x) and not (x["reparo_en"] or x["reparo_utilidad"]):
                avisos[k] = [items[k][0], fijo, items[k][2]]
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
            "low",
            "revision-avisos",
            r["id"],
            formato,
        )
        for k in avisos:
            if k.startswith("O"):
                faltan[int(k[1:]) - 1]["reparo"] = error or revision[k]
            elif k.startswith("S"):
                if not error and not revision[k].strip():
                    v[k] |= {"reparo_es": "", "arreglo_es": avisos[k][1]}
            elif error:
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
        crudas = [t for _, t in crudas]
        v = pregunta(r, items, m, crudas, textos)
        if veces == 2:
            w = pregunta(r, items, m, crudas, textos)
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
