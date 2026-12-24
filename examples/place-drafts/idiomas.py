"""Qué artículos leer de cada lugar: primero los del idioma de la zona, después inglés, y otros si faltan.
El idioma de la zona sale de Wikidata: las lenguas oficiales de la división más pequeña que las declara,
con las que no son de todo el país delante (catalán en Cataluña, galés en Gales).
  idiomas.py FUENTES SALIDA.json   -> {id: [{"idioma", "url", "local"}]}"""

import json
import re
import sys
from pathlib import Path
from urllib.parse import quote

from entrada import leer_jsonl
from identidad import entidades

NIVELES = 8
# Ediciones con muchos artículos hechos por un programa.
AUTOMATICAS = {"arz", "ce", "ceb", "lld", "min", "nan", "sv", "tt", "vi", "vo", "war"}
RESTO = ("es", "de", "fr", "it", "pt", "nl", "pl", "cs", "ru", "ja")
MAXIMO = 3


def valores(e, p):
    """Identificadores que da una propiedad, sin los que ya terminaron."""
    c = [
        x
        for x in e.get("claims", {}).get(p, [])
        if x.get("rank") != "deprecated"
        and x["mainsnak"].get("datavalue")
        and "P582" not in x.get("qualifiers", {})
    ]
    c = [x for x in c if x.get("rank") == "preferred"] or c
    v = [x["mainsnak"]["datavalue"]["value"] for x in c]
    return [x["id"] if isinstance(x, dict) else x for x in v]


def lenguas(q, E, codigo):
    """Códigos de las lenguas de la zona, por orden de preferencia."""
    nacionales = [
        codigo[z]
        for p in valores(E.get(q, {}), "P17")
        for z in valores(E.get(p, {}), "P37")
        if codigo.get(z)
    ]
    capa, vistos = [q], set()
    for _ in range(NIVELES):
        hay = [
            codigo[z]
            for x in capa
            for z in valores(E.get(x, {}), "P37")
            if codigo.get(z)
        ]
        if hay:
            return list(
                dict.fromkeys(sorted(hay, key=lambda c: c in nacionales) + nacionales)
            ), nacionales
        vistos |= set(capa)
        capa = [
            y for x in capa for y in valores(E.get(x, {}), "P131") if y not in vistos
        ]
    return list(dict.fromkeys(nacionales)), nacionales


def elegir(enlaces, zona, nacionales):
    """Hasta tres artículos: los de la zona, el inglés y, si aún hay menos de dos, el español.
    Si no hay ninguno de esos, el que exista."""
    hay = {k: v for k, v in enlaces.items() if k not in AUTOMATICAS or k in zona}
    propias = [z for z in zona if z in hay]
    regional = [z for z in propias if z not in nacionales]
    # Una lengua regional y otra de todo el país. Si no hay regional, basta una.
    orden = (regional[:1] + [z for z in propias if z in nacionales][:1]) or propias[:1]
    for z in (
        "en",
        "es",
    ):  # Lo demás solo completa: el español, si aún hay menos de dos.
        if z in hay and z not in orden and (z == "en" or len(orden) < 2):
            orden.append(z)
    if not orden:
        orden = [z for z in [*RESTO, *sorted(hay)] if z in hay][:1]
    return [{"idioma": z, "url": hay[z], "local": z in zona} for z in orden[:MAXIMO]]


def enlaces(e, ident):
    """Artículos de la entidad, según Wikidata y según Pírgano."""
    w = {
        k.removesuffix("wiki").replace("_", "-"): s["title"]
        for k, s in e.get("sitelinks", {}).items()
        if k.endswith("wiki") and k not in {"commonswiki", "specieswiki", "metawiki"}
    }
    w = {
        k: f"https://{k}.wikipedia.org/wiki/{quote(t.replace(' ', '_'), safe='()/,:')}"
        for k, t in w.items()
    }
    return w | (ident.get("wikipedia") or {})


def articulos(S):
    I = {
        a["id"]: a["identity"]
        for a in S
        if re.fullmatch(r"Q\d+", (a.get("identity") or {}).get("wikidata") or "")
    }
    E, capa = {}, {i["wikidata"] for i in I.values()}
    for _ in range(NIVELES):
        E |= entidades(sorted(capa), "claims|sitelinks")
        capa = {
            y for x in capa for p in ("P131", "P17") for y in valores(E.get(x, {}), p)
        } - E.keys()
        if not capa:
            break
    L = {z for e in E.values() for z in valores(e, "P37")}
    codigo = {
        z: (valores(e, "P424") or [""])[0].split("-")[0]
        for z, e in entidades(sorted(L), "claims").items()
    }
    out = {}
    for k, i in I.items():
        zona, nacionales = lenguas(i["wikidata"], E, codigo)
        out[k] = elegir(enlaces(E.get(i["wikidata"], {}), i), zona, nacionales)
    return out


if __name__ == "__main__":
    S = {a["id"]: a for a in leer_jsonl(sys.argv[1]) if a.get("id")}
    A = articulos(list(S.values()))
    Path(sys.argv[2]).write_text(json.dumps(A, ensure_ascii=False, indent=1))
    print(
        f"artículos por leer: {sum(map(len, A.values()))}, en idioma de la zona: {sum(x['local'] for v in A.values() for x in v)}"
    )
