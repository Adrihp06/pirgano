"""Indicadores de condiciones en el cuerpo completo. No constituyen prueba de vigencia."""

import re

from afirmaciones import huellas
from sujeto import normal

PATRONES = {
    "justificante": r"gratuit\w* (?:sur presentation|avec)|free admission (?:with|on presentation)|gratuidad (?:con|previa)|entrada gratuita (?:con|previa)|sur presentation d un justificatif|proof (?:of age )?required|se requiere justificante",
    "movilidad": r"(?:not suitable|unsuitable) for (?:visitors|people|persons) with (?:limited|reduced) mobility|not accessible to (?:visitors|people) with reduced mobility|pas accessible aux personnes a mobilite reduite|no apt[oa] para (?:personas con )?movilidad reducida",
    "privada": r"propiedad privada|private property|propriete privee|proprieta privata",
    "nominativa": r"biglietti sono nominativi|tickets are (?:personalised|personalized|nominative)|entradas son nominativas",
    "suspendido": r"no disponible (?:fins|hasta)|unavailable until further notice|non disponibile fino|indisponible jusqu",
    "cierres": r"(?:museu tanca|ferme le|closed on|cerrado el|cierra el) .{0,55}\d",
}
REQUISITOS = {
    "justificante": (
        r"justificante|acreditacion|documento acreditativo",
        r"proof|supporting document",
    ),
    "movilidad": (r"movilidad (?:limitada|reducida)", r"(?:limited|reduced) mobility"),
    "privada": (
        r"propiedad privada|finca privada",
        r"private (?:property|estate|land)|privately owned",
    ),
    "nominativa": (
        r"nominativ|nombre y apellido",
        r"named ticket|name|personalised|personalized",
    ),
    "suspendido": (
        r"no (?:esta )?disponible|suspendid",
        r"unavailable|not available|suspended",
    ),
    "cierres": (r"cierr|cerrad", r"clos"),
}


def detectar(paginas):
    vistos = set()
    hallazgos = []
    for clave, p in sorted(paginas.items(), key=lambda z: not z[1].get("actual")):
        lineas = list(p.get("lineas", {}).items())
        for j, (k, s) in enumerate(lineas):
            t = normal(s)
            for clase, patron in PATRONES.items():
                if not re.search(patron, t):
                    continue
                if not p.get("actual") and clase != "privada":
                    continue
                if (
                    clase == "privada"
                    and not p.get("actual")
                    and not re.search(r"actualmente|currently|is private property", t)
                ):
                    continue
                if (clave, clase, t) in vistos:
                    continue
                vistos.add((clave, clase, t))
                fin = j + 5
                if clase == "justificante":
                    fin = next(
                        (
                            m
                            for m in range(j + 1, len(lineas))
                            if lineas[m][1].lstrip().startswith("#")
                            or re.search(PATRONES["justificante"], normal(lineas[m][1]))
                        ),
                        len(lineas),
                    )
                hallazgos.append(
                    {
                        "pagina": clave,
                        "linea": k,
                        "clase": clase,
                        "contexto": dict(
                            lineas[
                                j if clase == "justificante" else max(0, j - 3) : fin
                            ]
                        ),
                    }
                )
    return hallazgos


def cubierto(clase, x):
    if re.search(
        r"sin justificante|no proof|without proof|sin acreditacion|not required|no se requiere",
        normal(x["es"] + " " + x["en"]),
    ):
        return False
    if clase == "nominativa" and not (
        re.search(r"documento|identificacion", normal(x["es"]))
        and re.search(r"identity|identification|\bid\b", normal(x["en"]))
    ):
        return False
    if clase == "movilidad" and not (
        re.search(r"no (?:es )?apt|no (?:es )?accesible", normal(x["es"]))
        and re.search(r"not suitable|unsuitable|not accessible", normal(x["en"]))
    ):
        return False
    return all(
        re.search(pat, normal(x[lang]))
        for lang, pat in zip(("es", "en"), REQUISITOS[clase], strict=True)
    )


def anclado(h, x, p):
    if h["clase"] == "suspendido":
        pos = list(h["contexto"]).index(h["linea"])
        anteriores = [
            s.strip() for s in list(h["contexto"].values())[:pos] if s.strip()
        ]
        if not anteriores or not any(anteriores[-1] in c for c in x.get("citas", [])):
            return False
    if h["clase"] == "justificante":
        edades = re.findall(
            r"(?:under|menores de) (\d+)", normal(x["es"] + " " + x["en"])
        )
        if not edades:
            return False
        for n in set(edades):
            if not all(
                re.search(pat + n + r"\b", normal(x[lang]))
                for lang, pat in (("es", "menores de "), ("en", "under "))
            ):
                return False
            if not any(
                re.search(
                    r"(?:under|menores de|moins de|enfants de|children aged) "
                    + n
                    + r"\b",
                    normal(s),
                )
                and any(s.strip() in c for c in x.get("citas", []))
                for s in h["contexto"].values()
            ):
                return False
    return bool(
        p.get("url")
        and p["url"] == x.get("url")
        and h["contexto"][h["linea"]].strip()
        and any(h["contexto"][h["linea"]].strip() in c for c in x.get("citas", []))
        and cubierto(h["clase"], x)
    )


def pendientes(paginas, pares):
    return [
        h
        for h in detectar(paginas)
        if not any(anclado(h, x, paginas[h["pagina"]]) for x in pares.values())
    ]


def afecta(h, x, p):
    t = normal(x["es"] + " " + x["en"])
    if h["clase"] == "justificante":
        if not re.search(r"gratuit|gratis|\bfree\b", t):
            return False
        edades = re.findall(
            r"(?:under|menores de|moins de|enfants de|children aged) (\d+)",
            normal(" ".join(h["contexto"].values())),
        )
        return any(re.search(r"(?:under|menores de) " + n + r"\b", t) for n in edades)
    if h["clase"] == "movilidad":
        return bool(
            re.search(
                r"wheelchair|silla de ruedas|accessible route|ruta accesible|path from|walk from|sendero desde|recorrido desde|mobility|movilidad",
                t,
            )
        )
    if h["clase"] == "nominativa":
        return bool(
            re.search(
                r"buy tickets|purchase tickets|comprar entradas|ticket purchase|compra de entradas|nominativ",
                t,
            )
        )
    if h["clase"] == "cierres":
        return bool(
            p.get("url") == x.get("url")
            and re.search(
                r"open daily|opens every|abre todos|abre a diario|abierto todos", t
            )
        )
    if h["clase"] == "privada":
        return bool(
            re.search(r"free access|public access|acceso libre|libre acceso", t)
        )
    if h["clase"] == "suspendido":
        return bool(
            re.search(
                r"includes access|incluye acceso|incluye la visita|includes a visit", t
            )
        )
    return False


def vigilar(out, paginas):
    if not paginas or not out.get("incluidos"):
        return out
    pares = dict(out["incluidos"])
    bajas = dict(out.get("descartes", {}))
    vetos = set(out.get("vetos", []))
    for h in detectar(paginas):
        p = paginas[h["pagina"]]
        for k, x in list(pares.items()):
            if afecta(h, x, p) and not anclado(h, x, p):
                bajas[k] = [
                    "condición sin respaldo bilingüe: " + h["clase"] + " " + h["linea"]
                ]
                vetos.update(huellas(x))
                del pares[k]
    avisos = [
        {k: h[k] for k in ("pagina", "linea", "clase")}
        for h in pendientes(paginas, pares)
    ]
    return out | {
        "incluidos": pares,
        "descartes": bajas,
        "vetos": sorted(vetos),
        "condiciones_pendientes": avisos,
    }
