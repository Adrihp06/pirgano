"""Conserva la salida bruta y genera solo borradores con pruebas literales y revisión completa."""

import collections
import json
import re
import sys
from datetime import datetime, timezone
from pathlib import Path

from afirmaciones import revisar_par
from alcance import anteriores, comprobar_contexto, firma_auditoria, vinculo
from alcance import prueba as prueba_identidad
from contraste import comprobar_registro, restricciones
from control import motivos, revisar_aviso
from entrada import leer_jsonl
from texto import norma
from verifica import dentro

D = Path(sys.argv[1])
C = collections.Counter()


def exacta(q, t):
    if not q:
        return ""
    if q in t:
        return q

    # Acotar por caracteres visibles, comprobar el tramo entero y copiarlo de la página.
    def indice(s):
        return [(c.lower(), i) for i, c in enumerate(s) if c.isalnum() or c in "$€£¥%"]

    a, b = indice(q), indice(t)
    if not a:
        return ""
    patron = "".join(c for c, i in a)
    texto = "".join(c for c, i in b)
    n = texto.find(patron)
    while n >= 0:
        ini, fin = b[n][1], b[n + len(a) - 1][1] + 1
        for i in range(ini, max(-1, ini - 10), -1):
            for j in range(fin, min(len(t) + 1, fin + 10)):
                if norma(t[i:j]) == norma(q):
                    return t[i:j]
        n = texto.find(patron, n + 1)
    return ""


previos = anteriores(D / "borradores.jsonl")
reg = {r["id"]: r for r in leer_jsonl(D / "registro.jsonl")}
with open(D / "borradores.partial", "w") as out:
    for item in leer_jsonl(D / "lugares.jsonl"):
        f = D / "lugares" / (item["id"] + ".json")
        r = json.loads(f.read_text())
        k = r["id"]
        l = r["lugar"]
        a = reg[k]
        F = r["en"]["frases"]
        P = r["practicos"]
        auditoria = json.loads((D / "auditoria" / f.name).read_text()) if F or P else {}
        V = auditoria.get("resultado", {})
        if r["id"] != item["id"]:
            raise ValueError("id distinto")
        anterior = comprobar_contexto(item, r, a, previos.get(k, {}))
        if (F or P) and auditoria.get("contexto") != firma_auditoria(r, D):
            raise ValueError("auditoría obsoleta")
        pags = [
            (p, (D / "paginas" / k / f"{p['n']}.md").read_text().split("\n---\n", 1)[1])
            for p in r["paginas"]
            if p["filtro"]["respuesta"] == "es del lugar"
        ]

        dia = datetime.now(timezone.utc).date()
        ctx = {
            "nombre": l["name"],
            "hoy": dia.isoformat(),
            "paginas": {
                str(p["n"]): {
                    "nombre": l["name"],
                    "fecha": p.get("leida") or "",
                    "url": p["url"],
                    "actual": p.get("fuente") in {"official", "site"}
                    and p.get("nombra_el_lugar")
                    and not p.get("varios_lugares")
                    and not p.get("cortada"),
                    "lineas": dict(enumerate(t.split("\n"))),
                }
                for p, t in pags
            },
        }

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
        conflicto = motivos(V["identidad"]) if V else []
        if anterior:
            conflicto.append(anterior)
        soporte = {}
        if (F or P) and (
            razon := prueba_identidad(
                item.get("type"),
                item.get("name", ""),
                V.get("identidad", {}),
                [t for _, t in pags],
                lugar=item,
                identidad=r.get("identidad"),
                registro=soporte,
            )
        ):
            conflicto.append(razon)
        if conflicto:
            dudas = True
            fallos["identidad"] = conflicto
        frases = []
        datos = []
        avisos = set()
        for i, s in enumerate(F, 1):
            key = f"S{i}"
            motivo = motivos(V[key]) + s["reparos"]
            motivo += restricciones(
                s["frase"],
                s["es"] or "",
                " ".join(H[k]["cita"] for k in s["hechos"] if k in H),
                citas=[H[k]["cita"] for k in s["hechos"] if k in H],
                **ctx,
            )
            motivo += revisar_par(
                {
                    "en": s["frase"],
                    "es": s["es"] or "",
                    "citas": [H[k]["cita"] for k in s["hechos"] if k in H],
                },
                **ctx,
            )
            if not s["es"] or not s["hechos"] or not set(s["hechos"]) <= H.keys():
                motivo.append("sin traducción o prueba")
            if motivo:
                fallos[key] = motivo
            elif not dudas:
                frases.append(s)
        for i, p in enumerate(P, 1):
            key = f"P{i}"
            motivo = revisar_aviso(
                p,
                V[key],
                dia,
                contexto=ctx
                | {
                    "citas": [p["cita"]] + [q["cita"] for q in p.get("condiciones", [])]
                },
            )
            if not motivo:
                motivo += revisar_par(
                    {
                        "en": p["aviso_en"],
                        "es": p["aviso_es"],
                        "citas": [p["cita"]]
                        + [q["cita"] for q in p.get("condiciones", [])],
                    },
                    **ctx,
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
