"""Medidas, calles, fechas, peligros y estados actuales que solo da Wikipedia. Varias ediciones cuentan como una.
Sale lo que confirma otra fuente: una página del lugar, la que cita el propio artículo, un dato con referencia
de Wikidata, el modelo del terreno u OpenStreetMap. Lo demás se quita de la frase y queda anotado."""

import json
import os
import re
import subprocess
import time
from pathlib import Path
from urllib.parse import urlsplit

from texto import cifras, exacta, limpia, norma, palabras
from verifica import valores

# Quita datos correctos además de falsos, así que solo se aplica si se pide.
ACTIVO = os.environ.get("FICHAS_RESPALDO", "0") == "1"
SIS, RECORTE = (
    (Path(__file__).parent / f"instrucciones/{n}.txt").read_text()
    for n in ("respaldo", "recorte")
)
CLASES = {"altitud", "medida", "calle", "fecha", "cifra", "peligro", "cierre", "estado"}
# Espejos de Wikipedia, redes y sitios que no se pueden leer.
FUERA = re.compile(
    r"wiki|dbpedia|alchetron|geohack|toolforge|youtu|facebook|instagram|twitter|x\.com|tiktok|flickr"
    r"|books\.google|google\.|archive\.|jstor|worldcat|viaf|findagrave|pinterest|doi\.org|issn"
)
PAGINAS = 6  # que se leen de más por lugar
TROZO = 1800  # caracteres que se enseñan de cada una
# Huecos que deja quitar palabras sin rehacer la frase.
COJA = re.compile(
    r"\b(?:of|in|on|at|from|to|the|a|an|and|is|was|are|were|by|for|with|its|has|between)\s*[.,;:)]"
    r"|\(\s*[,)]|,\s*[,)]|\b(?:from|of|in|at) (?:and|or|is|was)\b",
    re.IGNORECASE,
)
SIGLO = re.compile(
    r"si[eè]cle|siglo|s[eé]cul|secol|segle|jahrhundert|centur|wiek|stolet|stolj|vek|eeuw|århundr|sajand|αιών|世紀|세기",
    re.IGNORECASE,
)


def candidatas(lugar, hechos, notas, vistas):
    """Direcciones que citan los artículos junto a lo que dice cada hecho, con la web del catálogo delante."""
    out = [lugar["website"]] if lugar.get("website") else []
    sueltas = []
    for h in hechos:
        N = notas.get(h["url_articulo"], [])
        q = set(palabras(h["cita"])) | valores(h["cita"])
        cerca = sorted(
            (
                (len(q & (set(palabras(t)) | valores(t))) / max(1, len(q)), -n, u)
                for n, (t, u) in enumerate(N)
                if t
            ),
            reverse=True,
        )
        out += [u for p, _, v in cerca[:2] if p >= 0.4 for u in v[:2]]
        sueltas += [u for t, v in N if not t for u in v]
    buenas, sitios = [], set()
    for u in [*out, *sueltas]:
        p = urlsplit(u)
        sitio = p.netloc.removeprefix("www.")
        if (
            p.scheme not in ("http", "https")
            or FUERA.search(sitio)
            or u.split("#")[0].rstrip("/") in vistas
            or (sitio, p.path, p.query) in sitios
        ):
            continue
        sitios.add((sitio, p.path, p.query))
        buenas.append(u)
    return buenas[:PAGINAS]


def leer(urls, pirgano, config, copia):
    """Páginas de fuera, todas a la vez. Lo leído queda en `copia` y no se vuelve a pedir."""
    if copia.exists():
        return json.loads(copia.read_text())
    P = []
    if urls:
        try:
            r = subprocess.run(
                [pirgano, "-c", config, "fetch", "--json", *urls],
                capture_output=True,
                check=False,
                text=True,
                timeout=60,
            )
            P = json.loads(r.stdout).get("pages") or []
        except (subprocess.TimeoutExpired, ValueError):
            P = []
    out = [
        {
            "url": p.get("final_url") or p.get("url"),
            "titulo": p.get("title") or "",
            "texto": limpia(p["content"])[:60000],
            "leida": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        }
        for p in P
        if p.get("status") == "ok"
        and len(p.get("content") or "") > 80
        # Una dirección puede acabar en otro sitio que no sirve.
        and not FUERA.search(urlsplit(p.get("final_url") or p.get("url") or "").netloc)
    ]
    copia.parent.mkdir(exist_ok=True, parents=True)
    copia.write_text(json.dumps(out, ensure_ascii=False))
    return out


def trozos(texto, hechos, tope=TROZO):
    """Las líneas que comparten cifras o nombres con los hechos, con la anterior y la siguiente."""
    if len(texto) <= tope:
        return texto
    C = set().union(*(valores(h["cita"]) for h in hechos))
    W = {w for h in hechos for w in palabras(h["cita"]) if len(w) > 3}
    L = [z for s in texto.split("\n") for z in re.findall(r".{1,400}(?:\s|$)|\S+", s)]
    puntos = [
        (3 * len(valores(s) & C) + len(set(palabras(s)) & W), -n)
        for n, s in enumerate(L)
    ]
    elegidas, largo = set(), 0
    for p, n in sorted(puntos, reverse=True):
        if p < 2 or largo > tope:
            break
        for j in (-n - 1, -n, -n + 1):
            if 0 <= j < len(L) and j not in elegidas:
                elegidas.add(j)
                largo += len(L[j])
    out, previo = [], -1
    for j in sorted(elegidas):
        if j > previo + 1:
            out.append("[…]")
        out.append(L[j])
        previo = j
    return "\n".join(out)


def lineas_mapa(m, datos=()):
    """Lo que dicen el terreno, el mapa y los registros, en líneas que se pueden citar."""
    v = []
    if m.get("altitud"):
        a, b = m["altitud"]
        v.append(
            f"Modelo del terreno: el suelo junto al punto está entre {a} y {b} m de altitud."
        )
    if m.get("cota"):
        v.append(f"OpenStreetMap: cota del lugar, {m['cota']} m de altitud.")
    if m.get("calles"):
        v.append(
            "OpenStreetMap: calles a menos de 300 m: " + "; ".join(m["calles"]) + "."
        )
    for k, t in (
        ("largo_m", "{} m entre los puntos más alejados de su contorno"),
        ("recorrido_m", "{} m de recorrido"),
        ("area_ha", "{} ha de superficie"),
    ):
        if x := (m.get("medidas") or {}).get(k):
            v.append("OpenStreetMap: " + t.format(x) + ".")
    return {f"M{n}": s for n, s in enumerate([*v, *datos], 1)}


def copiado(cita, wiki):
    """La fuente repite las palabras de Wikipedia: no es independiente."""
    p = norma(cita).split()
    trozo = 12
    return len(p) >= trozo and any(
        " ".join(p[i : i + trozo]) in w for w in wiki for i in range(len(p) - trozo + 1)
    )


def metros(t):
    """Metros que dice un texto: 2,5 km, 1.946 m."""
    out = []
    t = re.sub(r"(?<=\d)[.,\u202f\u00a0 ](?=\d{3}(?!\d))", "", t)
    for n, u in re.findall(
        r"(\d+(?:[.,]\d+)?)\s*(km|kilomet\w*|kilóm\w*|m\b|met\w+)", t, re.IGNORECASE
    ):
        out.append(float(n.replace(",", ".")) * (1000 if u[0] in "kK" else 1))
    return out


def sirve(r, linea, tipo, m):
    """'' si la línea del mapa confirma de verdad la parte de riesgo."""
    if linea.startswith("Wikidata"):
        v = valores(r["texto"])
        return "" if v and v <= valores(linea) else "Wikidata no lo dice"
    if r["clase"] == "altitud":
        v = metros(r["texto"]) or [float(x) for x in cifras(r["texto"])]
        if not v:
            return "sin cifra"
        if m.get("cota"):
            return (
                ""
                if all(abs(x - m["cota"]) <= max(15, 0.01 * x) for x in v)
                else "el mapa da otra cota"
            )
        a, b = m.get("altitud") or (1, 0)
        sube = 60 if tipo == "nature.mountain" else 30
        return (
            ""
            if all(a - 30 <= x <= b + sube for x in v)
            else "el terreno está a otra altitud"
        )
    if r["clase"] == "calle":
        W = [w for c in m.get("calles") or [] if (w := set(palabras(c)))]

        def esta(t):
            n = set(palabras(t))
            return any(n <= w or w <= n for w in W) if n else True

        # Si nombra varias calles, tienen que estar todas.
        varias = re.split(r",|;| and | & ", r["texto"])
        n = set(palabras(r["texto"]))
        return (
            ""
            if n and (any(n <= w for w in W) or W and all(map(esta, varias)))
            else "esa calle no está al lado"
        )
    if r["clase"] == "medida":
        v = metros(r["texto"])
        med = m.get("medidas") or {}
        largos = [x for k, x in med.items() if k.endswith("_m")]
        if v and largos:
            return (
                ""
                if all(any(abs(x - y) <= 0.15 * y for y in largos) for x in v)
                else "el mapa da otra medida"
            )
        ha = med.get("area_ha")
        n = [
            float(x.replace(",", "."))
            for x in re.findall(r"\d+(?:[.,]\d+)?", r["texto"])
        ]
        return (
            ""
            if ha
            and n
            and all(min(abs(x - ha), abs(x * 100 - ha)) <= 0.15 * ha for x in n)
            else "el mapa no da esa medida"
        )
    return "el mapa no lo dice"


def revisar(partes, h, F, textos, wiki, tipo, m, propias):
    """Motivo para pedir otra respuesta, o ''. Deja en cada parte el apoyo copiado de su fuente."""
    if not isinstance(partes, list):
        return "falta la lista de partes"
    for r in partes:
        if (
            not isinstance(r, dict)
            or not {"texto", "clase", "fuente", "apoyo"} <= set(r)
            or not all(isinstance(z, str) for z in r.values())
            or r["clase"] not in CLASES
            or not r["texto"].strip()
        ):
            return "una parte está mal escrita"
        r["fuente"] = r["fuente"].strip("[] ")
        # Lo que se puede comparar con el mapa lo decide la cuenta, no el modelo.
        if not r["fuente"].startswith("W") or r.get("choca") == "sí":
            mapa = [k for k in F if k.startswith("M") and not sirve(r, F[k], tipo, m)]
            if mapa and r["clase"] in ("altitud", "medida", "calle"):
                r |= {"fuente": mapa[0], "apoyo": F[mapa[0]], "choca": "no"}
        if mal := sin_apoyo(r, F, textos, wiki, tipo, m):
            r |= {"apoyo": "", "fuente": "", "reparo": mal}
    firmes = set(propias).union(*(valores(r["texto"]) for r in partes))
    if faltan := valores(h["afirmacion"]) - firmes:
        return "no has señalado " + ", ".join(sorted(faltan))
    return ""


def senalar(partes, t, propias):
    """Una cifra que el modelo sigue sin señalar cuenta como parte sin apoyo."""
    vistas = " ".join(str(r.get("texto")) for r in partes if isinstance(r, dict))
    for z in re.findall(r"\S*\d\S*", t):
        z = z.strip('()[],.;:«»“”"')
        if not valores(z) <= valores(vistas) | propias:
            partes.append({"texto": z, "clase": "cifra", "fuente": "", "apoyo": ""})


def sin_apoyo(r, F, textos, wiki, tipo, m):
    """Por qué no vale el apoyo que da el modelo, o ''. Si vale, lo cambia por el texto de la fuente."""
    f = r["fuente"]
    if not f or not r["apoyo"].strip():
        return "sin otra fuente"
    if r.get("choca") == "sí":
        return "otra fuente da otro valor"
    if f not in F:
        return "la fuente no existe"
    if f.startswith("M"):
        r["apoyo"] = F[f]
        return sirve(r, F[f], tipo, m)
    q = exacta(r["apoyo"], textos[f])
    if not q:
        return "el apoyo no es copia literal"
    if copiado(q, wiki):
        return "la otra fuente repite el texto de Wikipedia"
    if not valores(r["texto"]) <= valores(q) and not (
        r["clase"] == "fecha"
        and SIGLO.search(q)
        and not valores(q)
        or r["clase"] in ("altitud", "medida")
        and redondeo(r["texto"], q)
    ):
        return "el apoyo no contiene su cifra"
    r["apoyo"] = q
    return ""


def redondeo(a, b):
    x, y = metros(a), metros(b)
    return bool(x) and all(any(abs(p - q) <= 0.03 * q for q in y) for p in x)


def contrastar(
    lugar, hechos, propias, fuera, mapa, datos, wiki, nombres, nivel, pide_json
):
    """`propias` y `fuera` son [(url, título, texto)]. Devuelve {id: {"resto", "riesgo"}}."""
    claves = {f"D{n}": k for n, k in enumerate(hechos, 1)}
    hechos = {d: hechos[k] for d, k in claves.items()}
    M = lineas_mapa(mapa, datos)
    textos = {f"W{n}": f"{t}\n{x}" for n, (_, t, x) in enumerate([*propias, *fuera], 1)}
    F = {**M, **textos}
    urls = {f"W{n}": u for n, (u, _, _) in enumerate([*propias, *fuera], 1)}
    cabeza = (
        f"Hoy es {time.strftime('%Y-%m-%d')}.\nLugar: {lugar['name']} ({lugar['type']}, {lugar['country']}); otros nombres: {', '.join(nombres[1:]) or '-'}\n\nFUENTES INDEPENDIENTES\n"
        + "\n".join(f"[{k}] {s}" for k, s in M.items())
        + "".join(
            f"\n[{k}] {urls[k]}\n<<<\n{trozos(t, hechos.values())}\n>>>"
            for k, t in textos.items()
        )
        + "\n\nDATOS DE WIKIPEDIA\n"
    )
    W = [norma(t) for t in wiki]
    propios = valores(" ".join(nombres))
    bien, mal = {}, dict.fromkeys(hechos, "")
    for vuelta in range(2):  # La segunda vez solo se pide lo que no valía.
        d, error = pide_json(
            SIS,
            cabeza
            + "\n".join(
                f"{i}. {hechos[i]['afirmacion']}\n   Cita: {hechos[i]['cita']}"
                + (f"\n   Tu respuesta anterior no valía: {m}" if m else "")
                for i, m in mal.items()
            ),
            nivel,
            "respaldo",
            lugar["id"],
            lambda d: "" if isinstance(d, dict) else "se esperaba un objeto",
        )
        for i in list(mal):
            if vuelta and isinstance(d, dict) and isinstance(d.get(i), list):
                senalar(d[i], hechos[i]["afirmacion"], propios)
            mal[i] = error or revisar(
                d.get(i), hechos[i], F, textos, W, lugar["type"], mapa, propios
            )
            if not mal[i]:
                bien[i] = {"riesgo": d[i], "resto": hechos[i]["afirmacion"]}
                del mal[i]
        if not mal:
            break
    # Sin una respuesta válida el dato no sale.
    bien |= {i: {"riesgo": [], "resto": "", "fallo": m} for i, m in mal.items()}
    recortar(bien, hechos, propios, lugar, pide_json)
    for x in bien.values():
        for r in x["riesgo"]:
            r["url"] = urls.get(r["fuente"], "")
    return {claves[i]: bien[i] for i in hechos}


def recortar(bien, hechos, propios, lugar, pide_json):
    """Escribe de nuevo los datos que llevan alguna parte sin apoyo."""
    quitar = {
        i: [r["texto"] for r in x["riesgo"] if not r["apoyo"]] for i, x in bien.items()
    }
    quitar = {i: q for i, q in quitar.items() if q}

    def vale(i, t):
        if not isinstance(t, str):
            return "falta"
        firmes = propios.union(
            *(valores(r["texto"]) for r in bien[i]["riesgo"] if r["apoyo"])
        )
        if sobran := valores(t) - firmes:
            return "conserva " + ", ".join(sorted(sobran))
        if COJA.search(t):
            return "la frase queda coja"
        if queda := [q for q in quitar[i] if len(q) > 3 and norma(q) in norma(t)]:
            return "conserva " + "; ".join(queda)
        return ""

    for i in quitar:
        bien[i]["resto"] = ""
    for _ in range(2):
        if not quitar:
            return
        d, _ = pide_json(
            RECORTE,
            json.dumps(
                {
                    i: {"frase": hechos[i]["afirmacion"], "quita": q}
                    for i, q in quitar.items()
                },
                ensure_ascii=False,
                indent=0,
            ),
            "low",
            "recorte",
            lugar["id"],
        )
        for i in list(quitar):
            t = d.get(i) if isinstance(d, dict) else None
            if not vale(i, t):
                bien[i]["resto"] = t.strip()
                del quitar[i]


LETRAS = {
    "two": "2",
    "three": "3",
    "four": "4",
    "five": "5",
    "six": "6",
    "seven": "7",
    "eight": "8",
    "nine": "9",
    "ten": "10",
    "twelve": "12",
    "fifteen": "15",
    "twenty": "20",
    "thirty": "30",
    "forty": "40",
    "fifty": "50",
    "sixty": "60",
    "seventy": "70",
    "eighty": "80",
    "ninety": "90",
    "hundred": "100",
}
EN_LETRAS = re.compile(
    rf"\b({'|'.join(LETRAS)})[ -](?:square )?(?:kilomet|met(?:re|er)|miles?\b|hectare|feet|foot|years?\b|centur)",
    re.IGNORECASE,
)


def medidas_en_letras(t):
    """«five kilometres» también es una medida."""
    return {LETRAS[x.lower()] for x in EN_LETRAS.findall(t)}


def respaldada(texto, hechos, nombres=()):
    """Cifras de una frase que solo dice Wikipedia."""
    hay = valores(" ".join(nombres))
    for h in hechos:
        if h.get("fuente") != "wikipedia":
            hay |= valores(h["cita"]) | valores(h.get("temporada", ""))
        for r in h.get("respaldo", []):
            hay |= valores(r["apoyo"]) | valores(r["texto"])
            hay |= medidas_en_letras(r["texto"])
    letras = medidas_en_letras(texto)
    if any(h.get("fuente") != "wikipedia" for h in hechos):
        letras = set()  # La otra fuente puede decirlo con letras en su idioma.
    return sorted((valores(texto) | letras) - hay)
