"""Conserva la salida bruta y genera solo borradores con pruebas literales y revisión completa."""

import collections
import json
import re
import sys
from datetime import date
from pathlib import Path

import respaldo
from afirmaciones import revisar_par
from alcance import anteriores, comprobar_contexto, firma_auditoria, vinculo
from contraste import comprobar_registro, restricciones
from control import (
    CERRADO,
    PRUDENTE,
    contradichas,
    motivos,
    revisar_aviso,
    sin_fechas,
)
from dictamen import actividad, aviso_tipo, conocidos, contexto_fuentes
from dictamen import prueba as prueba_identidad
from entrada import leer_jsonl
from texto import exacta, norma
from verifica import dentro

D = Path(sys.argv[1])
dia = date.fromisoformat(sys.argv[2])
C = collections.Counter()


previos = anteriores(D / "borradores.jsonl")
reg = {r["id"]: r for r in leer_jsonl(D / "registro.jsonl")}
fallidos = (
    json.loads((D / "fallos.json").read_text()) if (D / "fallos.json").exists() else {}
)
with open(D / "borradores.partial", "w") as out:
    for item in leer_jsonl(D / "lugares.jsonl"):
        f = D / "lugares" / (item["id"] + ".json")
        if item["id"] in fallidos or not f.exists():
            # Falta el borrador. El registro ya dice que hay que repetirlo.
            a = reg[item["id"]]
            a.update(
                estado="error técnico pendiente de reintento",
                motivo=fallidos.get(item["id"], "sin borrador"),
                prueba_identidad={},
            )
            a["vinculo"] = vinculo(a)
            C[a["estado"]] += 1
            vacio = {b: "" for b in ("resumen", "por_que_ir")}
            fila = a | {
                "en": vacio,
                "es": vacio,
                "frases": [],
                "hechos": {},
                "practicos": [],
                "exclusiones": {},
            }
            out.write(json.dumps(fila, ensure_ascii=False) + "\n")
            continue
        r = json.loads(f.read_text())
        k = r["id"]
        l = r["lugar"]
        a = reg[k]
        F = r["en"]["frases"]
        P = r["practicos"]
        ruta = D / "auditoria" / f.name
        auditoria = json.loads(ruta.read_text()) if (F or P) and ruta.exists() else {}
        falta = (F or P) and auditoria.get("contexto") != firma_auditoria(r, D)
        V = {} if falta else auditoria.get("resultado", {})
        if r["id"] != item["id"]:
            raise ValueError("id distinto")
        anterior = comprobar_contexto(item, r, a, previos.get(k, {}))
        pags = [
            (p, (D / "paginas" / k / f"{p['n']}.md").read_text().split("\n---\n", 1)[1])
            for p in r["paginas"]
            if p["filtro"]["respuesta"] == "es del lugar"
        ]

        hoy = dia.isoformat()
        ctx = contexto_fuentes(l, pags, hoy, r.get("identidad"))

        def prueba(h, pags=pags):
            for p, t in pags:
                if h.get("url", p["url"]) != p["url"] or not p["leida"]:
                    continue
                q = exacta(h["cita"], t) or exacta(h["cita"], p["titulo"] or "")
                if q:
                    C["recuperadas" if q != h["cita"] else "literales"] += 1
                    for campo in ("temporada", "fecha"):
                        if h.get(campo):
                            orig = exacta(h[campo], t) or exacta(
                                h[campo], p["titulo"] or ""
                            )
                            if not orig:
                                return False
                            h[campo] = orig
                    h.update(
                        cita=q,
                        url=p["url"],
                        pagina=p["n"],
                        fecha_lectura=p["leida"][:10],
                    )
                    return True
            C["sin tramo"] += 1
            return False

        H = {i: h for i, h in r["hechos"].items() if prueba(h)}
        dudas = (
            not r["identidad"]
            or r["identidad_dudosa"]
            or r["estado_pirgano"] in ("ambiguous", "error", "none")
        )
        wiki = {
            p["filtro"]["respuesta"] for p in r["paginas"] if p["fuente"] == "wikipedia"
        }
        dudas = dudas or ("es de otro sitio" in wiki and "es del lugar" in wiki)
        fallos = {}
        conflicto = [anterior] if anterior else []
        if falta:
            conflicto.append("auditoría pendiente")
        soporte = {}
        if V and (
            razon := prueba_identidad(
                item,
                r.get("identidad"),
                V["identidad"],
                [t for _, t in pags],
                titulos=[p["titulo"] or "" for p, _ in pags],
                urls=[p["url"] for p, _ in pags],
                registro=soporte,
            )
        ):
            conflicto.append(razon)
        if conflicto:
            dudas = True
            fallos["identidad"] = conflicto
        frases = []
        datos = []
        nombres = conocidos(item, r.get("identidad"))
        # La tabla de una página que solo trata de este lugar es de este lugar.
        solas = {p["url"] for p, _ in pags if p.get("varios_lugares") is False}
        tablas = [(p["url"], p["cita"]) for p in P if p["url"] in solas]
        avisos = set()
        for i, s in enumerate(F, 1):
            key = f"S{i}"
            if not V:
                fallos[key] = ["auditoría pendiente"]
                continue
            motivo = motivos(V[key]) + s["reparos"]
            s["frase"] = V[key].get("en") or s["frase"]
            s["es"] = V[key].get("es") or s["es"]
            # Lo añadido al corregir la frase trae sus propias citas.
            suyas = [
                c
                for k in s["hechos"]
                if k in H
                for c in (H[k]["cita"], *(z["apoyo"] for z in H[k].get("respaldo", [])))
            ]
            for n, c in enumerate(V[key].get("citas", []), 1):
                if any(norma(c) == norma(x) for x in suyas):
                    continue
                h = {"cita": c}
                if prueba(h):
                    h["fuente"] = next(
                        p["fuente"] for p, _ in pags if p["n"] == h["pagina"]
                    )
                    H[f"{key}c{n}"] = h
                    s["hechos"] = [*s["hechos"], f"{key}c{n}"]
            if "invalido" not in V[key]:
                s["uso"] = V[key]["uso"]
                if razon := actividad(s["uso"], ctx, hoy):
                    motivo.append(razon)
                if razon := sin_fechas(key, s["frase"], s["uso"]["estado"]):
                    motivo.append(razon)
            if respaldo.ACTIVO and (
                solas_wiki := respaldo.respaldada(
                    s["frase"], [H[k] for k in s["hechos"] if k in H], nombres
                )
            ):
                motivo.append("solo lo da Wikipedia: " + ", ".join(solas_wiki))
            motivo += restricciones(
                s["frase"],
                s["es"] or "",
                " ".join(H[k]["cita"] for k in s["hechos"] if k in H),
            )
            motivo += revisar_par(
                {
                    "en": s["frase"],
                    "es": s["es"] or "",
                    "citas": [H[k]["cita"] for k in s["hechos"] if k in H],
                }
            )
            if not s["es"] or not s["hechos"] or not set(s["hechos"]) <= H.keys():
                motivo.append("sin traducción o prueba")
            if motivo:
                fallos[key] = motivo
            elif not dudas:
                frases.append(s)
        for i, p in enumerate(P, 1):
            key = f"P{i}"
            if not V:
                fallos[key] = ["auditoría pendiente"]
                continue
            p["condiciones"] = V[key].get("condiciones", p.get("condiciones", []))
            motivo = revisar_aviso(p, V[key], dia)
            if "invalido" not in V[key] and (
                razon := sin_fechas(key, V[key]["aviso_en"])
            ):
                motivo.append(razon)
            if "invalido" not in V[key]:
                p["uso"] = V[key]["uso"]
                if razon := actividad(p["uso"], ctx, hoy):
                    motivo.append(razon)
            if not motivo:
                motivo += revisar_par(
                    {
                        "en": p["aviso_en"],
                        "es": p["aviso_es"],
                        "citas": [p["cita"]]
                        + [q["cita"] for q in p.get("condiciones", [])],
                        "url": p["url"],
                    },
                    tablas=tablas,
                )
            if (
                p["campo"] == "horario"
                and "all year" in p["valor_en"].lower()
                and not re.search(
                    r"daily|every day|days? of the week|(?:mon|tues|wednes|thurs|fri|satur|sun)days?",
                    p["valor_en"],
                    re.IGNORECASE,
                )
            ):
                motivo.append("temporada sin días de apertura")
            if (
                not prueba(p)
                or not dentro(p["valor"], p["cita"])
                or not all(prueba(c) for c in p.get("condiciones", []))
            ):
                motivo.append("sin prueba literal")
            if motivo:
                fallos[key] = motivo
            elif not dudas:
                clave = (p["campo"], norma(p["aviso_en"]), norma(p["aviso_es"]))
                if clave in avisos:
                    fallos[key] = ["aviso repetido"]
                else:
                    avisos.add(clave)
                    datos.append(p)
        # Dos textos ya aprobados que no pueden ser ciertos a la vez.
        cuerpo = V.get("borrador", {})
        vivas = {f"S{i}": s for i, s in enumerate(F, 1) if any(s is x for x in frases)}
        vivas |= {f"P{i}": p for i, p in enumerate(P, 1) if any(p is x for x in datos)}
        for key, motivo in contradichas(cuerpo, vivas).items():
            fallos[key] = [motivo]
            frases = [s for s in frases if s is not vivas[key]]
            datos = [p for p in datos if p is not vivas[key]]
        # Cierres que nadie confirma, o que se han quedado sin un texto correcto.
        sin_confirmar = [dict(x) for x in r.get("sin_confirmar", [])]
        for key, x in V.items():
            if (
                key in fallos
                and "invalido" not in x
                and x.get("uso", {}).get("estado") == "cierre anunciado"
                and not any(m.startswith(("fuente:", "servicio:")) for m in fallos[key])
            ):
                sin_confirmar.append(
                    {"cita": x["uso"]["apoyo"], "dato": x["uso"]["hoy"]}
                )
        if frases:
            for n, o in enumerate(cuerpo.get("omisiones", []), 1):
                if o.get("reparo", "sin segunda lectura"):
                    fallos[f"O{n}"] = [o.get("reparo", "sin segunda lectura")]
                    continue
                pag = pags[o["indice"]][0]
                if respaldo.ACTIVO and pag["fuente"] == "wikipedia":
                    fallos[f"O{n}"] = ["solo lo da Wikipedia"]
                    sin_confirmar.append({"cita": o["cita"], "dato": o["en"]})
                    continue
                if any(
                    norma(o["cita"]) in norma(H[h]["cita"])
                    or norma(H[h]["cita"]) in norma(o["cita"])
                    for s in frases
                    for h in s["hechos"]
                ):
                    fallos[f"O{n}"] = ["ya lo cuenta otra frase"]
                    continue
                H[f"O{n}"] = {
                    "cita": o["cita"],
                    "url": pag["url"],
                    "pagina": pag["n"],
                    "fecha_lectura": (pag["leida"] or "")[:10],
                }
                frases.append(
                    {
                        "bloque": "resumen",
                        "frase": o["en"],
                        "es": o["es"],
                        "hechos": [f"O{n}"],
                        "reparos": [],
                        "uso": {
                            "hoy": o["en"],
                            "estado": "cierre anunciado",
                            "apoyo": o["cita"].strip().split("\n")[0],
                            "cierre": "",
                        },
                    }
                )
                C["omisiones"] += 1
        dicho = [s["frase"] for s in frases] + [p["aviso_en"] for p in datos]
        if frases and not any(CERRADO.search(t) for t in dicho):
            for x in sin_confirmar:
                h = {"cita": x["cita"], "fuente": "aviso"}
                if prueba(h):
                    H["X1"] = h
                    frases.append(
                        {
                            "bloque": "por_que_ir",
                            "frase": PRUDENTE[0],
                            "es": PRUDENTE[1],
                            "hechos": ["X1"],
                            "reparos": [],
                            "uso": {
                                "hoy": "",
                                "estado": "no aplica",
                                "apoyo": "",
                                "cierre": "",
                            },
                        }
                    )
                    C["cierres por confirmar"] += 1
                    break
        if dudas and (
            F
            or P
            or anterior
            or r["identidad_dudosa"]
            or r["estado_pirgano"] == "ambiguous"
        ):
            a.update(
                estado="dudoso",
                motivo=" / ".join(conflicto)
                or "identidad sin confirmar o filtros de Wikipedia en conflicto",
            )
        elif (F or P) and not frases:
            a.update(
                estado="solo datos" if datos else "sin información",
                motivo="sin texto tras la revisión",
            )
        elif frases:
            a.update(estado="con borrador", motivo="")
        comprobar_registro(
            [f"S{i}" for i, s in enumerate(F, 1) if any(s is t for t in frases)]
            + [f"P{i}" for i, p in enumerate(P, 1) if any(p is t for t in datos)],
            fallos,
        )
        a["vinculo"] = vinculo(a)
        a["prueba_identidad"] = V.get("identidad", {})
        a["aviso_tipo"] = aviso_tipo(item, a["prueba_identidad"])
        a["discrepancias"] = [
            x
            for x in [
                *(
                    x["detalle"]
                    for x in a["prueba_identidad"].get("discrepancias") or []
                ),
                *r.get("discrepancias", []),
            ]
            if x
        ]
        a["sin_respaldo"] = r.get("sin_respaldo", [])
        a["cierres_por_confirmar"] = [x["dato"] for x in sin_confirmar]
        if falta or any("invalido" in x for x in V.values()):
            a["reintentar"] = True
        if soporte:
            pagina = pags[soporte.pop("indice")][0]
            a["soporte_identidad"] = soporte | {
                "pagina": pagina["n"],
                "url": pagina["url"],
            }
        C[a["estado"]] += 1
        C["frases"] += len(frases)
        C["prácticos"] += len(datos)
        bloques = {
            lang: {
                b: " ".join(s[c] for s in frases if s["bloque"] == b)
                for b in ("resumen", "por_que_ir")
            }
            for lang, c in [("en", "frase"), ("es", "es")]
        }
        out.write(
            json.dumps(
                dict(
                    **a,
                    **bloques,
                    frases=frases,
                    hechos={i: H[i] for s in frases for i in s["hechos"]},
                    practicos=datos,
                    exclusiones=fallos,
                ),
                ensure_ascii=False,
            )
            + "\n"
        )
(D / "borradores.partial").replace(D / "borradores.jsonl")
print(dict(C))
