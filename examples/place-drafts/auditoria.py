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
from datetime import date
from pathlib import Path

import respaldo
from alcance import firma_auditoria
from control import (
    CONTROLES,
    contradichas,
    motivos,
    omision,
    poner_fechas,
    revisar_aviso,
    sanear,
    sin_fechas,
    valida_revision,
)
from dictamen import actividad, contexto_fuentes, prueba, situado
from texto import con_meses, exacta, palabras
from verifica import mismas_cifras, valores

AQUI = Path(__file__).parent
SIS = (AQUI / "instrucciones/auditoria.txt").read_text()
NIVEL = os.environ.get("FICHAS_AUDITORIA", "low")
JUNTOS = 5  # avisos por llamada
SEGUNDO = (AQUI / "instrucciones/avisos.txt").read_text()
ARREGLO = (AQUI / "instrucciones/arreglo.txt").read_text()
VUELTAS = 2  # veces que se corrige un texto rechazado
# Con uno de estos reparos el dato no vale y no hay nada que corregir.
SIN_ARREGLO = (
    "fuente:",
    "vigencia:",
    "servicio:",
    "reparo_utilidad:",
    "sin comprobación",
)


def partes(texto):
    """{sección: instrucciones}. Lo que va antes de la primera marca es la entrada común."""
    trozos = re.split(r"^\[(\w+)\]\n", texto, flags=re.MULTILINE)
    return {"": trozos[0]} | dict(zip(trozos[1::2], trozos[2::2]))


SECCIONES = partes(SIS)


def mensaje(lugar, identidad, items, paginas, dia, aparte=None):
    # La lista de nombres del registro la usa el código. Al modelo solo le estorba.
    fuera = (
        {"nombres"}
        if "description" not in (identidad or {})
        else {"nombres", "municipio"}
    )
    identidad = {k: x for k, x in (identidad or {}).items() if k not in fuera}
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
    # La descripción del registro puede estar mal. Si la página dice el municipio que hay en el punto, manda el punto.
    i = v.get("identidad") or {}
    identidad = identidad or {}
    pueblos = identidad.get("municipio") or []
    if (
        not identidad.get("sin_registro")
        and i.get("localidad") == "no"
        and situado(pueblos, i.get("donde") or "", lugar["name"])
    ):
        identidad = {k: x for k, x in identidad.items() if k != "description"}
        v |= pide([], CONTROLES[:1])
    return sanear(v, items)


def defectos(k, item, x, ctx, dia):
    """Motivos por los que un texto no puede salir como está."""
    if "invalido" in x:
        return [x["invalido"]]
    if uso := actividad(x["uso"], ctx, dia.isoformat()):
        return [uso]
    if k.startswith("P"):
        return revisar_aviso(dict(item), x, dia) + (
            [m] if (m := sin_fechas(k, x["aviso_en"])) else []
        )
    return motivos(x) + (
        [m] if (m := sin_fechas(k, item[0], x["uso"]["estado"])) else []
    )


def corregible(motivos_, x):
    return (
        bool(motivos_)
        and "invalido" not in x
        and not any(m.startswith(SIN_ARREGLO) or "uso" in m[:12] for m in motivos_)
    )


def aplicar_arreglo(k, z, item, x, textos):
    """Pone en el control el texto corregido si sus citas y sus cifras están en `textos`.
    Lo que se quitó de una frase por falta de otra fuente no puede volver."""
    en, es = z["en"].strip(), z["es"].strip()
    if not en or not es or not mismas_cifras(en, es):
        return False
    nuevas = []
    for c in z["citas"]:
        q = next((q for t in textos if (q := exacta(c, t))), "")
        if not q:
            return False
        nuevas.append(q)
    quitado = item[3] if k.startswith("S") and len(item) > 3 else []
    if any(
        set(palabras(q)) | valores(q) <= set(palabras(en)) | valores(en)
        for q in quitado
    ):
        return False
    if k.startswith("P"):
        previas = [item["cita"], item.get("temporada") or ""]
        previas += [c["cita"] for c in item.get("condiciones", [])]
    else:
        previas = list(item[2])
    if not valores(en) <= valores(con_meses(" ".join([*previas, *nuevas]))):
        return False
    for c in x:
        if c.startswith("reparo_") or c in {
            "temporada",
            "cierres",
            "requisitos",
            "alcance",
            "traduccion",
        }:
            x[c] = ""
    if k.startswith("P"):
        x |= {"aviso_en": en, "aviso_es": es}
        puestas = [c["cita"] for c in item.get("condiciones", [])]
        item["condiciones"] = [
            c | {"integrada": True} for c in item.get("condiciones", [])
        ] + [
            {"cita": q, "en": "", "integrada": True} for q in nuevas if q not in puestas
        ]
    else:
        item[:3] = [en, es, [*previas, *(q for q in nuevas if q not in previas)]]
    return True


def completar(v, lugar, identidad, items, crudas, pags, dia, etapa, ident):
    """Corrige lo rechazado que tiene arreglo y pasa todos los avisos por otra lectura.
    Cambia `items`: los textos y las citas de lo que se corrige."""
    from modelo import pide_json

    textos = [t for _, t in pags]
    ctx = contexto_fuentes(lugar, pags, dia.isoformat(), identidad)
    m = mensaje(lugar, identidad, items, crudas, dia.isoformat())
    # Lo que falta se escribe aquí por primera vez y pasa por la misma segunda lectura.
    faltan = [
        z for o in v["borrador"].get("omisiones", [])[:2] if (z := omision(o, textos))
    ]
    if "invalido" not in v["borrador"]:
        v["borrador"]["omisiones"] = faltan
    if motivos(v["identidad"]):
        return v
    for o in faltan:
        o["reparo"] = "sin segunda lectura"
    cambiados = set()

    def texto(k):
        if k.startswith("O"):
            o = faltan[int(k[1:]) - 1]
            return [o["en"], o["es"], o["cita"]]
        if k.startswith("S"):
            return items[k]
        par = [v[k]["aviso_en"], v[k]["aviso_es"]]
        if k in cambiados:
            d = items[k]
            par.append([d["cita"], *(c["cita"] for c in d.get("condiciones", []))])
        return par

    def arreglar(malos):
        def formato(x):
            if not isinstance(x, dict) or set(x) != set(malos):
                return "faltan textos"
            for z in x.values():
                if (
                    not isinstance(z, dict)
                    or set(z) != {"en", "es", "citas"}
                    or not isinstance(z["en"], str)
                    or not isinstance(z["es"], str)
                    or not isinstance(z["citas"], list)
                    or not all(isinstance(c, str) for c in z["citas"])
                ):
                    return "campos incorrectos"
            return ""

        pedido = {
            k: {
                "dato": items[k] if k.startswith("P") else items[k][2:],
                "en": v[k]["aviso_en"] if k.startswith("P") else items[k][0],
                "es": v[k]["aviso_es"] if k.startswith("P") else items[k][1],
                "motivo": malos[k],
            }
            for k in malos
        }
        r, error = pide_json(
            ARREGLO,
            json.dumps(pedido, ensure_ascii=False) + "\n" + m,
            "low",
            etapa + "-arreglo",
            ident,
            formato,
        )
        if error:
            return set()
        # Una frase no recupera de Wikipedia lo que otra fuente no ha confirmado.
        propios = [
            t for p, t in pags if p["fuente"] != "wikipedia" or not respaldo.ACTIVO
        ]
        return {
            k
            for k in malos
            if aplicar_arreglo(
                k, r[k], items[k], v[k], textos if k.startswith("P") else propios
            )
        }

    def leer(claves):
        avisos = {k: texto(k) for k in claves}
        r, error = pide_json(
            SEGUNDO,
            json.dumps(avisos, ensure_ascii=False) + "\n" + m,
            "low",
            "revision-avisos",
            ident,
            lambda x: (
                ""
                if isinstance(x, dict)
                and set(x) == set(avisos)
                and all(isinstance(z, str) for z in x.values())
                else "faltan avisos"
            ),
        )
        return {
            k: "segunda revisión inválida: " + error if error else r[k].strip()
            for k in claves
        }

    mal = {k: d for k in items if (d := defectos(k, items[k], v[k], ctx, dia))}
    leidos = [k for k in items if k.startswith("P") and k not in mal]
    leidos += [f"O{n}" for n in range(1, len(faltan) + 1)]
    for vuelta in range(VUELTAS):
        malos = {k: d for k, d in mal.items() if corregible(d, v[k])}
        if malos:
            hechos = arreglar(malos)
            cambiados |= hechos
            for k in hechos:
                en, es = texto(k)[:2]
                estado = v[k]["uso"]["estado"]
                en, es = poner_fechas(k, en, es, estado)
                if k.startswith("P"):
                    v[k] |= {"aviso_en": en, "aviso_es": es}
                else:
                    items[k][:2] = [en, es]
            leidos += sorted(hechos)
        if not leidos:
            break
        mal = {}
        for k, reparo in leer(leidos).items():
            if k.startswith("O"):
                faltan[int(k[1:]) - 1]["reparo"] = reparo
            elif reparo:
                campo = "traduccion" if k.startswith("P") else "reparo_es"
                v[k][campo] = reparo
                mal[k] = [reparo]
            elif d := defectos(k, items[k], v[k], ctx, dia):
                mal[k] = d
        leidos = []
    return v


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
    from modelo import SinRespuesta

    A = D / "auditoria"
    A.mkdir(exist_ok=True)
    fallos = []

    def pregunta(r, items, crudas, pags, textos):
        items = json.loads(json.dumps(items))
        v = auditar(
            r["lugar"], r["identidad"], items, crudas, dia, textos, "auditoria", r["id"]
        )
        v = completar(
            v,
            r["lugar"],
            r["identidad"],
            items,
            crudas,
            pags,
            date.fromisoformat(dia),
            "auditoria",
            r["id"],
        )
        for k, x in items.items():
            if "invalido" in v[k]:
                continue
            if k.startswith("P"):
                v[k]["condiciones"] = x.get("condiciones", [])
            else:
                v[k] |= {"en": x[0], "es": x[1], "citas": x[2]}
        return v

    def audita(f):
        r = json.loads(f.read_text())
        items = {
            f"S{i}": [
                s["frase"],
                s["es"],
                [
                    c
                    for h in s["hechos"]
                    for c in (
                        r["hechos"][h]["cita"],
                        *(z["apoyo"] for z in r["hechos"][h].get("respaldo", [])),
                    )
                ],
                [q for h in s["hechos"] for q in r["hechos"][h].get("quitado", [])],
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
        h = hashlib.sha256(
            (SIS + SEGUNDO + ARREGLO + m + contexto).encode()
        ).hexdigest()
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
        v = pregunta(r, items, crudas, pags, textos)
        if veces == 2:
            w = pregunta(r, items, crudas, pags, textos)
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
