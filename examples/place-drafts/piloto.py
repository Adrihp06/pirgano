"""Pasos 1 a 6 de los borradores de ficha. No publica nada.
  piloto.py LUGARES.jsonl CARPETA [--fuentes YA_HECHAS.jsonl]
LUGARES es la salida de entrada.py. Se puede cortar y repetir: lo terminado no se rehace."""

import argparse
import hashlib
import json
import os
import re
import subprocess
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

AQUI = os.path.dirname(os.path.abspath(__file__))
ap = argparse.ArgumentParser()
ap.add_argument("lugares")
ap.add_argument("carpeta")
ap.add_argument("--fuentes")
ap.add_argument("--pirgano", default=os.environ.get("PIRGANO", "pirgano"))
ap.add_argument("--config", default=AQUI + "/ejemplo.toml")
ap.add_argument(
    "--niveles",
    default="low,low,high,high,low,high,low",
    help="filtro,extraccion,contexto,seleccion,redaccion,revision,traduccion",
)
A = ap.parse_args()
D = os.path.abspath(A.carpeta)
os.makedirs(D + "/lugares", exist_ok=True)
os.makedirs(D + "/paginas", exist_ok=True)
os.environ["FICHAS_REGISTRO"] = D + "/llamadas.jsonl"
import filtro
import verifica
from identidad import palabras
from modelo import SinRespuesta, SinSaldo, pide_json
from texto import limpia

N = dict(
    zip(
        (
            "filtro",
            "extraccion",
            "contexto",
            "seleccion",
            "redaccion",
            "revision",
            "traduccion",
        ),
        A.niveles.split(","),
    )
)
I = {
    n.split("-", 1)[1][:-4]: Path(f"{AQUI}/instrucciones/{n}").read_text()
    for n in os.listdir(AQUI + "/instrucciones")
    if "-" in n and n.endswith(".txt")
}
DUDOSAS = (
    json.loads(Path(D + "/dudosas.json").read_text())
    if os.path.exists(D + "/dudosas.json")
    else {}
)
paginas, votos = ThreadPoolExecutor(24), ThreadPoolExecutor(24)
fin = threading.Event()
wiki_cerrojo = threading.Lock()
MAX_WIKI = 20000


def lee_wiki(url, espera=1):
    with wiki_cerrojo:  # de una en una
        time.sleep(espera)
        try:
            r = subprocess.run(
                [A.pirgano, "-c", A.config, "fetch", "--json", url],
                capture_output=True,
                check=False,
                text=True,
                timeout=90,
            )
        except subprocess.TimeoutExpired:
            return None
    try:
        d = json.loads(r.stdout)
    except ValueError:
        return None
    d = (d.get("pages") or [{}])[0]
    c = d.get("content") or ""
    if d.get("status") != "ok" or len(c) < 200:
        return None
    corta = len(c) > MAX_WIKI
    return {
        "url": url,
        "final_url": d.get("final_url") or url,
        "title": d.get("title"),
        "content": c[:MAX_WIKI].rsplit("\n", 1)[0] if corta else c,
        "cut": corta,
        "published_at": d.get("published_at"),
        "retrieved_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "fuente": "wikipedia",
    }


def lee_pagina(l, ident, p, n):
    """Pasos 2, 3 y 4 (script) de una página."""
    k = f"{l['id']}/{n}"
    t = limpia(p["content"])
    os.makedirs(f"{D}/paginas/{l['id']}", exist_ok=True)
    with open(f"{D}/paginas/{k}.md", "w") as f:
        f.write(
            f"URL: {p['url']}\nFinal: {p.get('final_url')}\nTítulo: {p.get('title')}\nLeída: {p.get('retrieved_at')}\nFuente: {p['fuente']}\n---\n{t}\n"
        )
    s = {
        "n": n,
        "url": p.get("final_url") or p["url"],
        "titulo": p.get("title"),
        "fuente": p["fuente"],
        "leida": p.get("retrieved_at"),
        "publicada": p.get("published_at"),
        "varios_lugares": p.get("several_places"),
        "nombra_el_lugar": p.get("names_the_place", True),
        "cortada": p.get("cut", False),
        "hechos": [],
        "practicos": [],
        "rechazados": [],
    }
    s["filtro"] = filtro.decide(l, ident, p, N["filtro"], k)
    if s["filtro"]["respuesta"] != "es del lugar":
        return s

    def forma(d):
        return (
            ""
            if isinstance(d["hechos"], list) and isinstance(d["practicos"], list)
            else "faltan las listas"
        )

    d, reparo = pide_json(
        I["extraccion"],
        filtro.ficha(l, ident) + filtro.pagina(p),
        N["extraccion"],
        "extraccion",
        k,
        forma,
    )
    if reparo:
        raise ValueError(f"extracción de {k}: {reparo}")
    for clase, lista in (
        ("hecho", d["hechos"][:15]),
        ("practico", d["practicos"][:20]),
    ):
        for x in lista:
            m = verifica.dato(x, clase, t, p.get("title") or "")
            if not m and clase == "practico" and p["fuente"] == "wikipedia":
                m = "dato práctico de Wikipedia"
            if not m and x.get("campo") == "direccion":
                x["valor_en"] = x[
                    "valor"
                ]  # una dirección no se traduce ni se translitera
            if m:
                s["rechazados"].append({"motivo": m, "clase": clase, "dato": x})
            else:
                s["hechos" if clase == "hecho" else "practicos"].append(
                    {
                        k2: x.get(k2, "")
                        for k2 in (
                            ("tema", "afirmacion", "cita", "fecha")
                            if clase == "hecho"
                            else (
                                "campo",
                                "que",
                                "valor",
                                "valor_en",
                                "cita",
                                "temporada",
                            )
                        )
                    }
                )
    return s


def texto_pagina(l, s):
    return Path(f"{D}/paginas/{l['id']}/{s['n']}.md").read_text().split("\n---\n", 1)[1]


def buenas(pags):
    return [s for s in pags if s["filtro"]["respuesta"] == "es del lugar"]


def en_bloque(l, P):
    return "\n\n".join(
        f"PÁGINA {s['url']}\nTítulo: {s['titulo']}; publicada: {s['publicada'] or 'no lo dice'}\n<<<\n{texto_pagina(l, s)}\n>>>"
        for s in P
    )


def contrasta(l, pags, nombres):
    """Paso 4, segunda parte: dos lecturas independientes de cada dato con la página entera delante. Hace falta el sí de las dos.
    La segunda ve además las otras páginas del lugar, para cazar las contradicciones entre ellas."""

    def contexto(s):
        ids = {
            f"D{i}": (c, x)
            for i, (c, x) in enumerate(
                [("hechos", x) for x in s["hechos"]]
                + [("practicos", x) for x in s["practicos"]],
                1,
            )
        }
        if not ids:
            return
        t = texto_pagina(l, s)
        otras = [o for o in buenas(pags) if o is not s]
        m = (
            f"Hoy es {time.strftime('%Y-%m-%d')}. Página publicada: {s['publicada'] or 'no lo dice'}\nLugar pedido: {l['name']} ({l['type']}, {l['country']})\nOtros nombres del lugar: {', '.join(n for n in nombres[1:] if n) or '-'}\n\n"
            f"PÁGINA\nDirección: {s['url']}\nTítulo: {s['titulo']}\n<<<\n{t}\n>>>\n\n⟦OTRAS⟧DATOS\n"
            + "\n".join(
                f"{i}. "
                + (
                    x["afirmacion"]
                    if c == "hechos"
                    else f"{x['campo']}; se aplica a: {x['que'] or '-'}; valor: {x['valor_en']}; temporada: {x['temporada'] or '-'}"
                )
                + f"\n   Cita: {x['cita']}"
                for i, (c, x) in ids.items()
            )
        )
        forma = lambda d: (
            ""
            if all(
                isinstance(d.get(i), dict)
                and d[i].get("vale") in ("si", "sí", "no", "incompleto")
                for i in ids
            )
            else "faltan identificadores"
        )
        V = [
            f.result()
            for f in [
                votos.submit(
                    pide_json,
                    I["contexto"],
                    m.replace("⟦OTRAS⟧", x, 1),
                    N["contexto"],
                    "contexto",
                    f"{l['id']}/{s['n']}",
                    forma,
                )
                for x in (
                    "",
                    "OTRAS PÁGINAS DEL MISMO LUGAR\n" + en_bloque(l, otras) + "\n\n"
                    if otras
                    else "",
                )
            ]
        ]
        for i, (c, x) in ids.items():
            no = [
                str(d[i].get("motivo", ""))
                for d, rep in V
                if not rep and d[i]["vale"] == "no"
            ] + ["sin comprobar" for d, rep in V if rep]
            for d, rep in V:
                if rep or d[i]["vale"] != "incompleto":
                    continue
                q, e = str(d[i].get("falta") or ""), str(d[i].get("falta_en") or "")
                z = x.setdefault("condiciones", []) if c == "practicos" else []
                mal = (
                    verifica.condicion(
                        q,
                        e,
                        [k["cita"] for k in z],
                        t,
                        *(texto_pagina(l, o) for o in otras),
                    )
                    if c == "practicos"
                    else "incompleto"
                )
                if not mal:
                    z.append({"cita": q, "en": e})
                elif mal != "repetida":
                    no.append(f"{mal}: {d[i].get('motivo') or q}")
            if no:
                s[c].remove(x)
                s["rechazados"].append(
                    {
                        "motivo": f"contexto ({len(no)} de 2): " + " / ".join(no),
                        "clase": c[:-1],
                        "dato": x,
                    }
                )

    list(paginas.map(contexto, pags))


CLASES = {"motivo": "reason", "limite": "limit", "fondo": "background"}


def selecciona(l, hechos, prac):
    """Paso 4b: fuera la promoción y las contradicciones; marca qué hechos dan un motivo de visita. Devuelve (hechos, descartados)."""
    m = (
        f"Lugar: {l['name']} ({l['type']}, {l['country']})\n"
        + "\n".join(f"{i}. {h['afirmacion']}" for i, h in hechos.items())
        + "\n"
        + "\n".join(
            f"P{n}. {x['campo']}, {x['que']}: {x['valor_en']} {x['temporada']}"
            for n, x in enumerate(prac, 1)
        )
    )

    def forma(d):
        if any(d["clases"].get(i) not in ("promocion", *CLASES) for i in hechos):
            return "faltan clases"
        if not all(
            isinstance(c["datos"], list) and isinstance(c["conserva"], str)
            for c in d["contradicciones"]
        ):
            return "formato de las contradicciones"

    d, rep = pide_json(I["seleccion"], m, N["seleccion"], "seleccion", l["id"], forma)
    if rep:
        raise ValueError("selección: " + rep)
    fuera = {i: "promoción" for i in hechos if d["clases"][i] == "promocion"}
    for c in d["contradicciones"]:
        vivos = [
            i for i in c["datos"] if i not in fuera
        ]  # si el otro dato ya no está, no hay contradicción
        if len(vivos) < 2:
            continue
        for i in vivos:
            if i == c["conserva"]:
                continue
            t = f"contradice a {', '.join(j for j in c['datos'] if j != i)}: {c.get('motivo', '')}"
            t = re.sub(
                r"\b([FP])(\d+)\b",
                lambda z: (
                    "«"
                    + (
                        hechos[z[0]]["afirmacion"]
                        if z[0] in hechos
                        else prac[int(z[2]) - 1]["valor_en"]
                        if z[1] == "P" and 0 < int(z[2]) <= len(prac)
                        else z[0]
                    )
                    + "»"
                ),
                t,
            )
            if i in hechos:
                fuera[i] = t
            elif i[1:].isdigit() and 0 < int(i[1:]) <= len(prac):
                prac[int(i[1:]) - 1]["aviso"] = (
                    prac[int(i[1:]) - 1]["aviso"] + "; " + t
                ).strip("; ")
    cerrado = [
        hechos[i]["afirmacion"] if i in hechos else prac[int(i[1:]) - 1]["valor_en"]
        for i in d.get("cerrado") or []
        if i in hechos or (i[1:].isdigit() and 0 < int(i[1:]) <= len(prac))
    ]
    return (
        {
            i: {**h, "clase": d["clases"][i]}
            for i, h in hechos.items()
            if i not in fuera
        },
        [{"id": i, "motivo": t, "dato": hechos[i]} for i, t in fuera.items()],
        cerrado,
    )


def repasa(l, b, prac, pags):
    """Paso 6b: cada frase y cada dato práctico terminados contra todas las páginas del lugar. Lo que no se sostenga entero se quita."""
    F = b.get("frases") or []
    quitados = []
    X = {f"S{n}": f["frase"] for n, f in enumerate(F, 1)}
    X |= {
        f"P{n}": f"{x['campo']}; applies to: {x['que'] or '-'}; {x['valor_en']}"
        + (f"; season: {x['temporada']}" if x["temporada"] else "")
        + "".join(f"; condition: {c['en']}" for c in x.get("condiciones", []))
        for n, x in enumerate(prac, 1)
    }
    if not X:
        return quitados
    m = (
        f"Hoy es {time.strftime('%Y-%m-%d')}. Lugar: {l['name']} ({l['type']}, {l['country']})\n\n{en_bloque(l, buenas(pags))}\n\nFRASES Y DATOS PRÁCTICOS\n"
        + "\n".join(f"{i}. {t}" for i, t in X.items())
    )
    v, rep = pide_json(
        I["repaso"],
        m,
        N["contexto"],
        "repaso",
        l["id"],
        lambda v: (
            ""
            if all(v[i]["vale"] in ("si", "sí", "no") for i in X)
            else "faltan identificadores"
        ),
    )
    mal = {
        i: "repaso: " + (rep or str(v[i].get("motivo", "")))
        for i in X
        if rep or v[i]["vale"] == "no"
    }
    for n, f in enumerate(F, 1):
        if f"S{n}" in mal:
            f["reparos"].append(mal[f"S{n}"])
    for n, x in list(enumerate(prac, 1)):
        if f"P{n}" in mal:
            quitados.append({"id": f"P{n}", "motivo": mal[f"P{n}"], "dato": x})
    prac[:] = [x for n, x in enumerate(prac, 1) if f"P{n}" not in mal]
    if F:
        limpia_borrador(b)
    return quitados


def limpia_borrador(b):
    b["quitadas"] = b.get("quitadas", []) + [f for f in b["frases"] if f["reparos"]]
    b["frases"] = [f for f in b["frases"] if not f["reparos"]]
    for k in ("resumen", "por_que_ir"):
        b[k] = " ".join(f["frase"].strip() for f in b["frases"] if f["bloque"] == k)


def redacta(l, hechos, nombres):
    ev = (
        "EVIDENCE\n"
        + f"Place requested: {l['name']} ({l['type']}, {l['country']})\n"
        + "\n".join(
            f"{i} [{h['tema']}; {CLASES[h['clase']]}] {h['afirmacion']}\n   Quote: {h['cita']}"
            for i, h in hechos.items()
        )
    )

    def forma(d):
        for b in ("resumen", "por_que_ir"):
            if not isinstance(d[b], list) or not all(
                isinstance(f["frase"], str) and isinstance(f["hechos"], list)
                for f in d[b]
            ):
                return "formato de los bloques"

    extra, historial = "", []
    for vuelta in (1, 2):
        # sin motivos de visita, «Por qué ir» queda vacío aunque el modelo escriba algo
        d, reparo = pide_json(
            I["redaccion"], ev + extra, N["redaccion"], "redaccion", l["id"], forma
        )
        if reparo:
            raise ValueError("redacción: " + reparo)
        if not any(h["clase"] == "motivo" for h in hechos.values()):
            d["por_que_ir"] = []
        F = [
            (b, f)
            for b in ("resumen", "por_que_ir")
            for f in d[b]
            if f["frase"].strip()
        ]
        for b, f in F:
            f["reparos"] = verifica.frase(f, hechos, nombres)
            if b == "por_que_ir" and not any(
                hechos.get(i, {}).get("clase") in ("motivo", "limite")
                for i in f["hechos"]
            ):
                f["reparos"].append("no se apoya en ningún motivo de visita")
        if F:
            m = (
                "FACTS\n"
                + "\n".join(
                    f"{i}. {h['afirmacion']}\n   Quote: {h['cita']}"
                    for i, h in hechos.items()
                )
                + f"\n\nDRAFT about {l['name']} (also called: {', '.join(n for n in nombres[1:] if n) or '-'})\n"
                + "\n".join(f"S{n}. {f['frase']}" for n, (_, f) in enumerate(F, 1))
            )
            v, rep = pide_json(
                I["revision"],
                m,
                N["revision"],
                "revision",
                l["id"],
                lambda v, F=F: (
                    ""
                    if all(
                        v[f"S{n}"]["veredicto"] in ("ok", "no")
                        for n in range(1, len(F) + 1)
                    )
                    else "faltan frases"
                ),
            )
            for n, (_, f) in enumerate(F, 1):
                x = {"veredicto": "no", "sobra": "sin revisar"} if rep else v[f"S{n}"]
                if x["veredicto"] == "no":
                    f["reparos"].append("revisión: " + str(x.get("sobra", "")))
        tx = {
            b: " ".join(f["frase"].strip() for c, f in F if c == b)
            for b in ("resumen", "por_que_ir")
        }
        av = verifica.bloques(tx["resumen"], tx["por_que_ir"])
        sal = {**tx, "frases": [{"bloque": b, **f} for b, f in F], "avisos": av}
        malas = [f for _, f in F if f["reparos"]]
        historial.append(
            {
                "vuelta": vuelta,
                "frases": len(F),
                "señaladas": [
                    {"frase": f["frase"], "reparos": list(f["reparos"])} for f in malas
                ],
                "avisos": av,
            }
        )
        if not malas and not av:
            break
        extra = (
            "\n\nA checker rejected parts of your previous draft. Write both blocks again without those problems; drop a sentence if it cannot be supported.\nPREVIOUS DRAFT: "
            + json.dumps(d, ensure_ascii=False, default=str)
            + "\nPROBLEMS:\n"
            + "\n".join(
                [f"- {f['frase']} -> {'; '.join(f['reparos'])}" for f in malas]
                + ["- " + a for a in av]
            )
        )
    # nada dudoso: la frase que sigue señalada tras reescribir se quita
    limpia_borrador(sal)
    return sal, historial


def traduce(l, b, hechos):
    """Frase a frase, con una segunda lectura. La frase que siga mal traducida se queda sin español."""
    F = b.get("frases") or []
    citas = lambda f: "".join(
        f"\n    cita: {hechos[h]['cita']}" for h in f["hechos"] if h in hechos
    )
    if not F:
        return {"resumen": "", "por_que_ir": "", "avisos": []}
    ids = {f"S{n}": f for n, f in enumerate(F, 1)}
    bien, motivos = {}, {}
    for vuelta in (1, 2):
        faltan = [i for i in ids if i not in bien]
        if not faltan:
            break
        m = "\n".join(
            f"{i}. {ids[i]['frase']}"
            + (
                f"   [la traducción anterior no valía: {motivos[i]}]"
                if i in motivos
                else ""
            )
            + citas(ids[i])
            for i in faltan
        )
        d, rep = pide_json(
            I["traduccion"],
            f"Lugar: {l['name']}\n{m}",
            N["traduccion"] if vuelta == 1 else "low",
            "traduccion",
            l["id"],
            lambda d, faltan=faltan: (
                ""
                if all(isinstance(d.get(i), str) and d[i].strip() for i in faltan)
                else "faltan frases"
            ),
        )
        if rep:
            motivos.update({i: rep for i in faltan})
            continue
        v, rep = pide_json(
            I["revision-traduccion"],
            "\n".join(
                f"{i}. EN: {ids[i]['frase']}\n    ES: {d[i]}{citas(ids[i])}"
                for i in faltan
            ),
            N["revision"],
            "revision-traduccion",
            l["id"],
            lambda v, faltan=faltan: (
                ""
                if all(v[i]["veredicto"] in ("ok", "no") for i in faltan)
                else "faltan frases"
            ),
        )
        for i in faltan:
            if rep:
                motivos[i] = rep
            elif v[i]["veredicto"] == "no":
                motivos[i] = str(v[i].get("motivo", ""))
            elif not verifica.mismas_cifras(ids[i]["frase"], d[i]):
                motivos[i] = "cifras distintas"
            else:
                bien[i] = d[i].strip()
    for i, f in ids.items():
        f["es"] = bien.get(i, "")
    return {
        **{
            k: " ".join(f["es"] for f in F if f["bloque"] == k and f["es"])
            for k in ("resumen", "por_que_ir")
        },
        "avisos": [
            f"sin traducir: {ids[i]['frase']} ({motivos.get(i)})"
            for i in ids
            if i not in bien
        ],
    }


def ficha(l, a):
    t0 = time.time()
    sin_leer = []
    ident = a.get("identity")
    cual = "unproven" if a.get("unproven_pages") else a["status"]
    P = [
        {**p, "fuente": cual}
        for p in (a.get("pages") or []) + (a.get("unproven_pages") or [])
        if p.get("content")
    ]
    if not ident or a["status"] in ("ambiguous", "none", "error") or l["id"] in DUDOSAS:
        P = []
    else:
        w = ident.get("wikipedia") or {}
        for i in ("en", "es"):
            if w.get(i):
                for intento, espera in enumerate((1, 15, 40), 1):
                    x = lee_wiki(w[i], espera)
                    with wiki_cerrojo, open(D + "/wiki.jsonl", "a") as log:
                        print(
                            json.dumps(
                                {
                                    "id": l["id"],
                                    "url": w[i],
                                    "intento": intento,
                                    "ok": bool(x),
                                    "utc": time.strftime("%FT%TZ", time.gmtime()),
                                }
                            ),
                            file=log,
                        )
                    if x:
                        break
                if x:
                    P.append(x)
                else:
                    sin_leer.append(w[i])
    al = l.get("aliases") or {}
    nombres = list(
        dict.fromkeys(
            [l["name"], (ident or {}).get("label") or ""]
            + [
                y
                for v in (al.values() if isinstance(al, dict) else [al])
                for y in (v if isinstance(v, list) else [v])
            ]
        )
    )
    t1 = time.time()
    pags = list(
        paginas.map(lambda np: lee_pagina(l, ident, np[1], np[0]), enumerate(P, 1))
    )
    dud = DUDOSAS.get(
        l["id"]
    )  # solo por un alias y lejos del punto: vale si el título de una página aceptada lleva el nombre pedido
    if dud and any(
        s["filtro"]["respuesta"] == "es del lugar"
        and set(palabras(l["name"])) <= set(palabras(s["titulo"]))
        for s in pags
    ):
        dud = None
    if dud:
        for s in pags:
            s["hechos"], s["practicos"] = [], []
    contrasta(l, pags, nombres)
    t2 = time.time()
    hechos, prac, vistas = {}, [], set()
    for s in pags:
        for h in s["hechos"]:
            k = verifica.norma(h["cita"])
            if k in vistas:
                continue
            vistas.add(k)
            hechos[f"F{len(hechos) + 1}"] = {
                **h,
                "url": s["url"],
                "fuente": s["fuente"],
                "leida": s["leida"],
                "publicada": s["publicada"],
            }
        for x in s["practicos"]:
            k = (x["campo"], verifica.norma(x["valor"]), x["que"].casefold())
            if k in vistas:
                continue
            vistas.add(k)
            anos = sorted(
                y
                for y in verifica.cifras(
                    x["cita"] + " " + x["temporada"] + " " + (s["publicada"] or "")[:4]
                )
                if len(y) == 4 and "1990" < y < time.strftime("%Y")
            )
            prac.append(
                {
                    **x,
                    "url": s["url"],
                    "fuente": s["fuente"],
                    "consultado": (s["leida"] or "")[:10],
                    "aviso": "; ".join(
                        (["puede ser antiguo: " + ", ".join(anos)] if anos else [])
                        + (
                            ["la página no dice qué moneda es «$»"]
                            if x["campo"] == "precio"
                            and "$" in x["valor"]
                            and l["country"] != "US"
                            else []
                        )
                    ),
                }
            )
    hechos, descartados, cerrado = (
        selecciona(l, hechos, prac) if hechos or prac else ({}, [], [])
    )
    b, hist = (
        redacta(l, hechos, nombres)
        if hechos
        else ({"resumen": "", "por_que_ir": "", "frases": [], "avisos": []}, [])
    )
    descartados += repasa(l, b, prac, pags)
    es = traduce(l, b, hechos)
    web = [s for s in pags if s["fuente"] != "wikipedia"]
    r = {
        "id": l["id"],
        "lugar": l,
        "estado_pirgano": a["status"],
        "identidad": ident,
        "en": b,
        "es": es,
        "practicos": prac,
        "hechos": hechos,
        "descartados": descartados,
        "cerrado": cerrado,
        "paginas": pags,
        "historial": hist,
        "a_revisar": (
            ["el filtro rechazó todas las páginas"]
            if pags and all(s["filtro"]["respuesta"] != "es del lugar" for s in pags)
            else ["el filtro rechazó todas las páginas de la web"]
            if web and all(s["filtro"]["respuesta"] != "es del lugar" for s in web)
            else []
        )
        + [f"no se pudo leer {u}" for u in sin_leer]
        + ([] if hechos else ["sin datos: sin borrador"]),
        "sin_leer": sin_leer,
        "identidad_dudosa": dud,
        "segundos": {
            "pirgano": round((a.get("elapsed_ms") or 0) / 1000, 1),
            "wikipedia": round(t1 - t0, 1),
            "leer": round(t2 - t1, 1),
            "redactar": round(time.time() - t2, 1),
        },
        "fuentes_sha": huella(a),
    }
    tmp = f"{D}/lugares/{l['id']}.tmp"
    with open(tmp, "w") as f:
        json.dump(r, f, ensure_ascii=False, indent=1)
    os.replace(tmp, tmp[:-3] + "json")
    print(
        f"{l['name'][:40]:40} {a['status']:9} páginas {sum(s['filtro']['respuesta'] == 'es del lugar' for s in pags)}/{len(pags)} hechos {len(hechos)} prácticos {len(prac)} señaladas {sum(bool(f['reparos']) for f in b.get('frases', []))} {time.time() - t0:.0f} s",
        flush=True,
    )


def huella(a):
    return hashlib.sha256(
        json.dumps(
            [
                a["status"],
                a.get("identity"),
                DUDOSAS.get(a.get("id")),
                [
                    (p["url"], p.get("content"))
                    for p in (a.get("pages") or []) + (a.get("unproven_pages") or [])
                ],
            ]
        ).encode()
    ).hexdigest()[:16]


def hecho(l, a):
    f = f"{D}/lugares/{l['id']}.json"
    if not os.path.exists(f):
        return False
    r = json.loads(Path(f).read_text())
    return r.get("fuentes_sha") == huella(a) and not r.get("sin_leer")


L = {l["id"]: l for l in map(json.loads, Path(A.lugares).read_text().splitlines())}
if not all(re.fullmatch(r"[A-Za-z0-9_-]+", k) for k in L):
    raise ValueError("id no válido")
S = A.fuentes or D + "/fuentes.jsonl"
fallos = []
sin_saldo = threading.Event()


def uno(l, a):
    if sin_saldo.is_set() or hecho(l, a):
        return
    try:
        ficha(l, a)
    except SinSaldo as e:
        sin_saldo.set()
        fallos.append((l["id"], f"SIN SALDO: {e}"))
    except (RuntimeError, ValueError, TypeError, KeyError, OSError, SinRespuesta) as e:
        fallos.append((l["id"], f"{type(e).__name__}: {e}"))


t0 = time.time()
sources = {
    a["id"]: a for a in map(json.loads, Path(S).read_text().splitlines()) if a.get("id")
}
with ThreadPoolExecutor(12) as pool:
    jobs = []
    for k, l in L.items():
        if k not in sources:
            fallos.append((k, "sin respuesta de Pírgano"))
        else:
            jobs.append(pool.submit(uno, l, sources[k]))
    for job in jobs:
        job.result()
print(
    f"{time.time() - t0:.0f} s; lugares {len(os.listdir(D + '/lugares'))}/{len(L)}; fallos {len(fallos)}"
)
for f in fallos:
    print("FALLO", *f)
with open(D + "/fallos.json", "w") as o:
    json.dump(dict(fallos), o, ensure_ascii=False)
sys.exit(bool(fallos))
