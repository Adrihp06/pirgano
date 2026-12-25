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
from urllib.parse import urlsplit

from alcance import huella, incompatible, retencion
from dictamen import situado
from entrada import leer_jsonl

AQUI = os.path.dirname(os.path.abspath(__file__))
ap = argparse.ArgumentParser()
ap.add_argument("lugares")
ap.add_argument("carpeta")
ap.add_argument("--fuentes")
ap.add_argument("--pirgano", default=os.environ.get("PIRGANO", "pirgano"))
ap.add_argument("--config", default=AQUI + "/ejemplo.toml")
ap.add_argument(
    "--niveles",
    default="low,none,low,low,low,low,none",
    help="filtro,extraccion,contexto,seleccion,redaccion,revision,traduccion",
)
A = ap.parse_args()
D = os.path.abspath(A.carpeta)
os.makedirs(D + "/lugares", exist_ok=True)
os.makedirs(D + "/paginas", exist_ok=True)
os.environ["FICHAS_REGISTRO"] = D + "/llamadas.jsonl"
import filtro
import respaldo
import verifica
from modelo import SinRespuesta, SinSaldo, pide_json
from texto import exacta, limpia, tramo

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


def leido(nombre):
    f = Path(D, nombre)
    return json.loads(f.read_text()) if f.exists() else {}


MAPA, NOTAS, ENTIDADES = map(leido, ("mapa.json", "referencias.json", "entidades.json"))
DUDOSAS = (
    json.loads(Path(D + "/dudosas.json").read_text())
    if os.path.exists(D + "/dudosas.json")
    else {}
)


def duda_previa(l, a):
    return (
        retencion(l)
        or DUDOSAS.get(l["id"])
        or incompatible(l["type"], a.get("identity"))
    )


paginas, votos = ThreadPoolExecutor(24), ThreadPoolExecutor(24)
wiki_cerrojo, log_cerrojo = threading.Lock(), threading.Lock()
MAX_WIKI = 20000
INGLES = {"AU", "CA", "GB", "IE", "NZ", "US"}
RITMO = float(os.environ.get("FICHAS_RITMO_WIKI", "6.5"))
POR_LECTURA = 25  # datos que se contrastan en una llamada
ultima = [0.0]


def lee_wiki(url, espera=0):
    """Un artículo. Lo leído queda en `wiki/` y no se vuelve a pedir."""
    copia = Path(D, "wiki", hashlib.sha256(url.encode()).hexdigest()[:20] + ".json")
    if copia.exists():
        return json.loads(copia.read_text())
    with wiki_cerrojo:  # de una en una y con pausa: Wikipedia bloquea las ráfagas
        time.sleep(max(espera, ultima[0] + RITMO - time.time(), 0))
        ultima[0] = time.time()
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
    x = {
        "url": url,
        "final_url": d.get("final_url") or url,
        "title": d.get("title"),
        "content": c[:MAX_WIKI].rsplit("\n", 1)[0] if corta else c,
        "cut": corta,
        "published_at": d.get("published_at"),
        "retrieved_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "fuente": "wikipedia",
    }
    copia.parent.mkdir(exist_ok=True)
    copia.write_text(json.dumps(x, ensure_ascii=False))
    return x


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
        "pedida": p["url"],
        "titulo": p.get("title"),
        "fuente": p["fuente"],
        "leida": p.get("retrieved_at"),
        "publicada": p.get("published_at"),
        "varios_lugares": p.get("several_places"),
        "nombra_el_lugar": p.get("names_the_place"),
        "cortada": p.get("cut", False),
        "idioma": p.get("idioma", ""),
        "hechos": [],
        "practicos": [],
        "rechazados": [],
    }
    s["filtro"] = filtro.decide(l, ident, p, N["filtro"], k)
    if s["filtro"]["respuesta"] == "es del lugar" and p["fuente"] == "unproven":
        # Puede ser de un homónimo: tiene que decir además en qué población está.
        pueblo = MAPA.get(l["id"], {}).get("municipio", []) + [l.get("locality")]
        if not situado(pueblo, f"{p.get('title')}\n{t}", l["name"]):
            s["filtro"] |= {"respuesta": "no se sabe", "reparo": "no dice dónde está"}
    if s["filtro"]["respuesta"] != "es del lugar":
        return s

    extrae(l, ident, p, s, t)
    return s


def extrae(l, ident, p, s, t, pista="", nivel=None):
    """Datos de una página, con sus comprobaciones. `pista` pide solo lo que faltó la primera vez."""
    k = f"{l['id']}/{s['n']}"

    def forma(d):
        return (
            ""
            if isinstance(d["hechos"], list) and isinstance(d["practicos"], list)
            else "faltan las listas"
        )

    d, reparo = pide_json(
        I["extraccion"],
        filtro.ficha(l, ident) + filtro.pagina(p) + pista,
        nivel or N["extraccion"],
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


HORAS = re.compile(r"\b\d{1,2}\s?(?:[:.h]\s?\d{2}\b|h\b|Uhr|am\b|pm\b)", re.IGNORECASE)
IMPORTE = re.compile(
    r"(?:€|£|\bCHF|\bFr\.)\s?\d|\d\s?(?:€|£|Kč|zł|CHF\b|EUR\b|euros?\b)"
)
PISTA = (
    "\n\nEn la primera lectura no se encontró {} y la página parece darlo. Búscalo solo a él: el general del"
    ' lugar, con sus días, excepciones y temporada. Devuelve "hechos" vacío, y "practicos" vacío si es de otra cosa.'
)


def repesca(l, ident, P, pags):
    """El horario o el precio que una página propia parece dar y no salió la primera vez."""
    propias = [s for s in buenas(pags) if s["fuente"] != "wikipedia"]
    tareas = []
    for campo, patron, nombre in (
        ("horario", HORAS, "el horario de visita"),
        ("precio", IMPORTE, "el precio de la entrada"),
    ):
        if any(x["campo"] == campo for s in propias for x in s["practicos"]):
            continue
        veces = [(len(patron.findall(texto_pagina(l, s))), -s["n"], s) for s in propias]
        n, _, s = max(veces, key=lambda z: z[:2], default=(0, 0, None))
        if n > 1:
            tareas.append((campo, nombre, s))

    def lee(tarea):
        campo, nombre, s = tarea
        aparte = {"n": s["n"], "hechos": [], "practicos": [], "rechazados": []}
        try:
            extrae(
                l,
                ident,
                P[s["n"] - 1],
                aparte,
                texto_pagina(l, s).rstrip("\n"),
                PISTA.format(nombre),
                "low",
            )
        except ValueError:
            return s, []
        return s, [x for x in aparte["practicos"] if x["campo"] == campo]

    for s, datos in list(paginas.map(lee, tareas)):
        s["practicos"] += datos


def respalda(l, pags, nombres):
    """Medidas, calles, fechas y estados que solo da Wikipedia: sale lo que confirma otra fuente.
    Devuelve lo que se ha quitado y los cierres que nadie confirma."""
    if not respaldo.ACTIVO:
        return [], []
    wiki = [s for s in buenas(pags) if s["fuente"] == "wikipedia"]
    hechos = {}
    for s in wiki:
        for h in s["hechos"]:
            hechos[f"D{len(hechos) + 1}"] = (s, h)
    if not hechos:
        return [], []
    vista = {
        i: h | {"fuente": "wikipedia", "url_articulo": s.get("pedida") or s["url"]}
        for i, (s, h) in hechos.items()
    }
    propias = [
        (s["url"], s["titulo"] or "", texto_pagina(l, s))
        for s in buenas(pags)
        if s["fuente"] != "wikipedia"
    ]
    vistas = {s["url"].split("#")[0].rstrip("/") for s in pags}
    fuera = respaldo.leer(
        respaldo.candidatas(l, vista.values(), NOTAS, vistas),
        A.pirgano,
        A.config,
        Path(D, "fuera", l["id"] + ".json"),
    )
    r = respaldo.contrastar(
        l,
        vista,
        propias,
        [(p["url"], p["titulo"], p["texto"]) for p in fuera],
        MAPA.get(l["id"], {}),
        (ENTIDADES.get(l["id"]) or {}).get("datos", []),
        [texto_pagina(l, s) for s in wiki],
        nombres,
        N["contexto"],
        pide_json,
    )
    quitado, cierres = [], []
    for i, (s, h) in hechos.items():
        x = r[i]
        faltan = [z for z in x["riesgo"] if not z["apoyo"]]
        if faltan or x.get("fallo"):
            quitado.append(
                {
                    "dato": h["afirmacion"],
                    "queda": x["resto"],
                    "motivo": x.get("fallo")
                    or "solo lo da Wikipedia: "
                    + "; ".join(
                        f"{z['texto']} ({z['clase']}, {z['reparo']})" for z in faltan
                    ),
                }
            )
            if any(z["clase"] == "cierre" for z in faltan):
                cierres.append({"cita": h["cita"], "dato": h["afirmacion"]})
            h["reducido"] = True
            h["quitado"] = [z["texto"] for z in faltan]
        h["respaldo"] = [z for z in x["riesgo"] if z["apoyo"]]
        if not x["resto"].strip():
            s["hechos"].remove(h)
        elif faltan:
            h["afirmacion"] = x["resto"].strip()
            if h["tema"] == "estado" and any(z["clase"] == "cierre" for z in faltan):
                h["tema"] = "contexto"
    return quitado, cierres


def cita_visible(h):
    """La cita de un hecho recortado contiene lo que se quitó, así que no se enseña a quien redacta."""
    if h.get("reducido"):
        return " / ".join(z["apoyo"] for z in h.get("respaldo", [])) or "(omitted)"
    return h["cita"]


def texto_pagina(l, s):
    return Path(f"{D}/paginas/{l['id']}/{s['n']}.md").read_text().split("\n---\n", 1)[1]


def repetido(x, prac):
    """El mismo teléfono o la misma dirección, escritos de otra forma en otra página."""

    def esencia(y):
        if y["campo"] == "telefono":
            return re.sub(r"\D", "", y["valor"])[-8:]
        return sorted(set(verifica.norma(y["valor"]).split()))

    return x["campo"] in ("telefono", "direccion") and any(
        y["campo"] == x["campo"] and esencia(y) == esencia(x) for y in prac
    )


def buenas(pags):
    return [s for s in pags if s["filtro"]["respuesta"] == "es del lugar"]


def en_bloque(l, P):
    return "\n\n".join(
        f"PÁGINA {s['url']}\nTítulo: {s['titulo']}; publicada: {s['publicada'] or 'no lo dice'}\n<<<\n{texto_pagina(l, s)}\n>>>"
        for s in P
    )


def condicion(x, falta, falta_en, textos):
    """Añade al dato práctico la condición que le falta. Devuelve el motivo si no se puede."""
    puestas = x.setdefault("condiciones", [])
    for t in textos:
        # El modelo salta a veces una marca de formato: se copia de la página el trozo entero.
        if q := exacta(falta, t) or tramo(falta, t):
            falta = q
            break
    mal = verifica.condicion(falta, falta_en, [k["cita"] for k in puestas], *textos)
    if not mal:
        puestas.append({"cita": falta, "en": falta_en})
    return "" if mal == "repetida" else mal


def contrasta(l, pags, nombres):
    """Paso 4, segunda parte: cada dato, con todas las páginas del lugar delante.
    Devuelve las contradicciones entre páginas, que se apartan sin elegir ninguna versión."""
    B = buenas(pags)
    datos = [(s, c, x) for s in B for c in ("hechos", "practicos") for x in s[c]]
    textos = {s["n"]: texto_pagina(l, s) for s in B}
    choques = []
    cabeza = (
        f"Hoy es {time.strftime('%Y-%m-%d')}.\nLugar pedido: {l['name']} ({l['type']}, {l['country']})\nOtros nombres del lugar: {', '.join(n for n in nombres[1:] if n) or '-'}\n\n"
        + "\n\n".join(
            f"PÁGINA {s['n']}\nDirección: {s['url']}\nTítulo: {s['titulo']}; publicada: {s['publicada'] or 'no lo dice'}\n<<<\n{textos[s['n']]}\n>>>"
            for s in B
        )
        + "\n\nDATOS\n"
    )

    def lectura(grupo):
        ids = {f"D{i}": g for i, g in enumerate(grupo, 1)}
        m = cabeza + "\n".join(
            f"{i}. [página {s['n']}] "
            + (
                x["afirmacion"]
                if c == "hechos"
                else f"{x['campo']}; se aplica a: {x['que'] or '-'}; valor: {x['valor_en']}; temporada: {x['temporada'] or '-'}"
            )
            + f"\n   Cita: {x['cita']}"
            for i, (s, c, x) in ids.items()
        )

        def forma(d):
            for i in ids:
                if not isinstance(d.get(i), dict) or d[i].get("vale") not in (
                    "si",
                    "sí",
                    "no",
                    "contradicho",
                    "incompleto",
                ):
                    return "faltan identificadores"
            return ""

        return ids, *pide_json(
            I["contexto"], m, N["contexto"], "contexto", l["id"], forma
        )

    grupos = [datos[n : n + POR_LECTURA] for n in range(0, len(datos), POR_LECTURA)]
    for ids, d, rep in list(votos.map(lectura, grupos)):
        for i, (s, c, x) in ids.items():
            v = {"vale": "no", "motivo": "sin comprobar"} if rep else d[i]
            vale, motivo = v["vale"], str(v.get("motivo") or "")
            if vale in ("si", "sí"):
                continue
            if vale == "incompleto" and c == "practicos":
                falta = [str(v.get(k) or "") for k in ("falta", "falta_en")]
                if not (motivo := condicion(x, *falta, textos.values())):
                    continue
            elif vale == "contradicho":
                dato = x.get("afirmacion") or f"{x['campo']}: {x['valor_en']}"
                choques.append(f"{dato} ({s['url']}): {motivo}")
                resto = str(v.get("resto") or "").strip()
                if (
                    c == "hechos"
                    and resto
                    and verifica.cifras(resto) < verifica.cifras(dato)
                ):
                    x["sin_discrepancia"], x["afirmacion"] = dato, resto
                    continue
            s[c].remove(x)
            s["rechazados"].append(
                {"motivo": f"contexto: {vale}: {motivo}", "clase": c[:-1], "dato": x}
            )
    return choques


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
    fuera = {
        i: "promoción"
        for i in hechos
        if d["clases"][i] == "promocion" and hechos[i]["tema"] != "estado"
    }
    choques = []
    for c in d["contradicciones"]:
        vivos = [
            i for i in c["datos"] if i not in fuera
        ]  # si el otro dato ya no está, no hay contradicción
        if len(vivos) < 2:
            continue
        dichos = [
            hechos[i]["afirmacion"] if i in hechos else prac[int(i[1:]) - 1]["valor_en"]
            for i in vivos
            if i in hechos or (i[1:].isdigit() and 0 < int(i[1:]) <= len(prac))
        ]
        choques.append(" / ".join(dichos) + f": {c.get('motivo', '')}")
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
        choques,
    )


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
            f"{i} [{'status' if h['tema'] == 'estado' else h['tema']}; {CLASES[h['clase']]}; {'own site' if h['fuente'] in ('official', 'site') else 'reference work'}] {h['afirmacion']}\n   Quote: {cita_visible(h)}"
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
            if respaldo.ACTIVO and (
                solas := respaldo.respaldada(
                    f["frase"], [hechos[i] for i in f["hechos"] if i in hechos], nombres
                )
            ):
                f["reparos"].append("only Wikipedia gives " + ", ".join(solas))
            if b == "por_que_ir" and not any(
                hechos.get(i, {}).get("clase") in ("motivo", "limite")
                for i in f["hechos"]
            ):
                f["reparos"].append("no se apoya en ningún motivo de visita")
        if F:
            m = (
                "FACTS\n"
                + "\n".join(
                    f"{i}. {h['afirmacion']}\n   Quote: {cita_visible(h)}"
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
        f"\n    cita: {cita_visible(hechos[h])}" for h in f["hechos"] if h in hechos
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
    if not ident or a["status"] in ("ambiguous", "none", "error") or duda_previa(l, a):
        P = []
    else:
        for w in a.get("articulos") or []:
            for intento, espera in enumerate((0, 15, 40), 1):
                x = lee_wiki(w["url"], espera)
                with log_cerrojo, open(D + "/wiki.jsonl", "a") as log:
                    print(
                        json.dumps(
                            {
                                "id": l["id"],
                                "url": w["url"],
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
                P.append({**x, "idioma": w["idioma"], "local": w["local"]})
            else:
                sin_leer.append(w["url"])
        # Primero lo propio y lo local. Las versiones inglesas y lo general completan.
        P.sort(
            key=lambda p: (
                p["fuente"] == "wikipedia" and not p["local"],
                "/en/" in (p.get("final_url") or p["url"])
                and l["country"] not in INGLES,
                p["fuente"] == "wikipedia",
            )
        )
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
    dud = duda_previa(l, a)
    if dud:
        for s in pags:
            s["hechos"], s["practicos"] = [], []
    else:
        repesca(l, ident, P, pags)
    choques = contrasta(l, pags, nombres)
    quitado, cierres = respalda(l, pags, nombres)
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
            if k in vistas or repetido(x, prac):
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
    hechos, descartados, cerrado, mas = (
        selecciona(l, hechos, prac) if hechos or prac else ({}, [], [], [])
    )
    b, hist = (
        redacta(l, hechos, nombres)
        if hechos
        else ({"resumen": "", "por_que_ir": "", "frases": [], "avisos": []}, [])
    )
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
        "sin_respaldo": quitado,
        "sin_confirmar": cierres,
        "discrepancias": choques + mas,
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
        "fuentes_sha": huella(l, a, duda_previa(l, a)),
    }
    tmp = f"{D}/lugares/{l['id']}.tmp"
    with open(tmp, "w") as f:
        json.dump(r, f, ensure_ascii=False, indent=1)
    os.replace(tmp, tmp[:-3] + "json")
    print(
        f"{l['name'][:40]:40} {a['status']:9} páginas {sum(s['filtro']['respuesta'] == 'es del lugar' for s in pags)}/{len(pags)} hechos {len(hechos)} prácticos {len(prac)} señaladas {sum(bool(f['reparos']) for f in b.get('frases', []))} {time.time() - t0:.0f} s",
        flush=True,
    )


def hecho(l, a):
    f = f"{D}/lugares/{l['id']}.json"
    if not os.path.exists(f):
        return False
    r = json.loads(Path(f).read_text())
    return r.get("fuentes_sha") == huella(l, a, duda_previa(l, a)) and not r.get(
        "sin_leer"
    )


L = {l["id"]: l for l in leer_jsonl(A.lugares)}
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
sources = {a["id"]: a for a in leer_jsonl(S) if a.get("id")}
for k, a in sources.items():
    if a["status"] == "site" and not a.get("identity") and a.get("pages"):
        # Ningún registro conoce el lugar. Hasta que la auditoría lo pruebe, solo hay una web.
        a["identity"] = {
            "label": "",
            "osm": "web:" + urlsplit(a["pages"][0]["url"]).netloc,
            "sin_registro": True,
            "municipio": MAPA.get(k, {}).get("municipio", []),
        }
    elif a.get("identity"):
        a["identity"]["municipio"] = MAPA.get(k, {}).get("municipio", [])
if os.path.exists(D + "/articulos.json"):
    for k, v in json.loads(Path(D + "/articulos.json").read_text()).items():
        a = sources[k]
        a["articulos"] = v
        # El título local es otro nombre conocido del lugar.
        a["identity"]["nombres"] = (ENTIDADES.get(k) or {}).get("nombres", [])
        a["identity"]["wikipedia"] = (a["identity"].get("wikipedia") or {}) | {
            x["idioma"]: x["url"] for x in v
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
# 75: faltan lugares y se puede repetir. 1: no queda saldo y no tiene sentido seguir.
sys.exit(1 if sin_saldo.is_set() else 75 if fallos else 0)
