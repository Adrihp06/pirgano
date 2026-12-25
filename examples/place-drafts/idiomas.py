"""Qué artículos leer de cada lugar: primero los del idioma de la zona, después inglés, y otros si faltan.
El idioma de la zona sale de Wikidata: las lenguas oficiales de la división más pequeña que las declara,
con las que no son de todo el país delante (catalán en Cataluña, galés en Gales).
  idiomas.py FUENTES SALIDA.json ENTIDADES.json   -> {id: [{"idioma", "url", "local"}]}
ENTIDADES guarda los nombres que Wikidata da a cada lugar y sus medidas y fechas que llevan una referencia
que no es Wikipedia -> {id: {"nombres", "datos"}}"""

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


MEDIDAS = {
    "P2044": "altitud",
    "P2048": "altura",
    "P2043": "longitud",
    "P2046": "superficie",
    "P4511": "profundidad",
}
FECHAS = {"P571": "creación o construcción", "P1619": "apertura oficial"}
UNIDADES = {
    "Q11573": "m",
    "Q828224": "km",
    "Q712226": "km²",
    "Q35852": "ha",
    "Q25343": "m²",
}


def datos(e):
    """Medidas y fechas de Wikidata que citan una fuente que no es Wikipedia, en líneas legibles."""
    out = []
    for p, nombre in (MEDIDAS | FECHAS).items():
        for c in e.get("claims", {}).get(p, []):
            fuente = next(
                (
                    x["datavalue"]["value"]
                    for r in c.get("references", [])
                    for q in ("P854", "P248")
                    for x in r["snaks"].get(q, [])
                    if x.get("datavalue")
                ),
                None,
            )
            v = c["mainsnak"].get("datavalue", {}).get("value")
            if not fuente or not v or c.get("rank") == "deprecated":
                continue
            fuente = fuente["id"] if isinstance(fuente, dict) else fuente
            if "wiki" in fuente:
                continue
            if p in MEDIDAS:
                u = UNIDADES.get(v["unit"].rsplit("/", 1)[-1])
                valor = f"{v['amount'].lstrip('+')} {u}" if u else ""
            elif v["precision"] >= 9:
                valor = v["time"][1:5].lstrip("0")
            else:
                valor = (
                    f"siglo {(int(v['time'][1:5]) + 99) // 100}"
                    if v["precision"] == 7
                    else ""
                )
            if valor:
                out.append(f"Wikidata, según {fuente}: {nombre} {valor}.")
    return out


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


def de_pirgano(ident):
    """Los artículos ya vienen ordenados por la lengua del lugar. None si esta versión no los da."""
    if "articles" not in ident:
        return None
    A = ident["articles"] or []
    orden = [x for x in A if x.get("local")][:2]
    for z in ("en", "es"):
        otro = next((x for x in A if x["language"] == z and x not in orden), None)
        if otro and (z == "en" or len(orden) < 2):
            orden.append(otro)
    # Los de `automatic_articles` los escribió un programa y no se leen.
    return [
        {"idioma": x["language"], "url": x["url"], "local": bool(x.get("local"))}
        for x in (orden or A[:1])[:MAXIMO]
    ]


def articulos(S):
    I = {
        a["id"]: a["identity"]
        for a in S
        if re.fullmatch(r"Q\d+", (a.get("identity") or {}).get("wikidata") or "")
    }
    E, capa = {}, {i["wikidata"] for i in I.values()}
    for _ in range(NIVELES):
        E |= entidades(
            sorted(capa), "claims|sitelinks" + ("" if E else "|labels|aliases")
        )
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
    out, fichas = {}, {}
    for k, i in I.items():
        e = E.get(i["wikidata"], {})
        fichas[k] = {
            "nombres": sorted(
                {x["value"] for x in e.get("labels", {}).values()}
                | {x["value"] for v in e.get("aliases", {}).values() for x in v}
            ),
            "datos": datos(e),
        }
        zona, nacionales = lenguas(i["wikidata"], E, codigo)
        out[k] = elegir(enlaces(E.get(i["wikidata"], {}), i), zona, nacionales)
    for a in S:
        v = de_pirgano(a.get("identity") or {})
        if v is not None and (v or a["id"] in out):
            out[a["id"]] = v
            fichas.setdefault(a["id"], {"nombres": [], "datos": []})
    return out, fichas


if __name__ == "__main__":
    S = {a["id"]: a for a in leer_jsonl(sys.argv[1]) if a.get("id")}
    A, F = articulos(list(S.values()))
    Path(sys.argv[3]).write_text(json.dumps(F, ensure_ascii=False))
    Path(sys.argv[2]).write_text(json.dumps(A, ensure_ascii=False, indent=1))
    print(
        f"artículos por leer: {sum(map(len, A.values()))}, en idioma de la zona: {sum(x['local'] for v in A.values() for x in v)}"
    )
