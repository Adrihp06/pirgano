"""Contrato de revisión final. Una omisión nunca equivale a aprobación."""

import re

from contraste import restricciones
from dictamen import ACTIVIDAD, IDENTIDAD, citas_ausentes, defecto
from texto import cifras, con_meses, del_lote, exacta, literal
from verifica import mismas_cifras

FRASE = {"reparo_en", "reparo_es", "reparo_utilidad", "uso"}
PRACTICO = {
    "fuente",
    "vigencia",
    "servicio",
    "temporada",
    "cierres",
    "requisitos",
    "alcance",
    "traduccion",
    "aviso_en",
    "aviso_es",
    "uso",
}


MONEDAS = {
    r"€|\bEUR\b|\beuros?\b": "EUR",
    r"£|\bGBP\b": "GBP",
    r"¥|円|\bJPY\b|\byen(?:es)?\b": "JPY",
    r"(?<!\w)S?Fr\.?(?=\s*\d|\W|$)|\bCHF\b|\bfrancos? suizos?\b|\bSwiss francs?\b": "CHF",
    r"\bUSD\b|\bUS\$": "USD",
    r"\bCAD\b|\bCA\$": "CAD",
    r"\bAUD\b|\bAU?\$": "AUD",
    r"\bMXN\b": "MXN",
    r"\bS\$|\bSGD\b": "SGD",
    r"\bDKK\b": "DKK",
    r"\bSEK\b": "SEK",
    r"\bNOK\b": "NOK",
    r"\bISK\b": "ISK",
    r"(?<![\w])kr\b\.?": "kr",
    r"\bPLN\b|zł|\bzloty": "PLN",
    r"\bCZK\b|Kč": "CZK",
    r"\bHUF\b|\bFt\b": "HUF",
    r"\bRON\b|\blei\b": "RON",
    r"\bTRY\b|₺|\bTL\b": "TRY",
    r"\bBGN\b|\bлв": "BGN",
    r"\bRUB\b|₽|\bруб": "RUB",
    r"\bUAH\b|₴|\bгрн": "UAH",
    r"\bKRW\b|₩|원": "KRW",
    r"\bCNY\b|\bRMB\b|元": "CNY",
    r"\bINR\b|₹": "INR",
    r"\bBRL\b|R\$": "BRL",
    r"\bPEN\b|S/\.?\s*(?=\d)": "PEN",
}


def monedas(t):
    return {m for patron, m in MONEDAS.items() if re.search(patron, t)}


FECHA = re.compile(
    r"\d|\b(?:mon|tues|wednes|thurs|fri|satur|sun)days?\b|weekend|holiday|easter|christmas|new year"
    r"|\b(?:january|february|march|april|may|june|july|august|september|october|november|december)\b"
    r"|winter|summer|spring|autumn|until further notice|permanently|\bdates?\b",
    re.IGNORECASE,
)
SIN_FECHAS = (" (no dates published)", " (sin fechas publicadas)")
SIN_ANO = (" (year not stated)", " (la página no indica el año)")
_MES = r"(?:jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*\.?"
_DIA = rf"(?:\d{{1,2}}(?:st|nd|rd|th)?(?: of)? {_MES}|{_MES} \d{{1,2}}(?:st|nd|rd|th)?\b|\b\d{{1,2}}/\d{{1,2}}\b)"
TRAMO = re.compile(
    rf"{_DIA}\W{{0,3}}(?:to|until|till|and|through|-|–|—)\W{{0,3}}{_DIA}", re.IGNORECASE
)
CERRADO = re.compile(r"\bclos(?:ed|es|ure|ing days?)\b|\bshut\b", re.IGNORECASE)


def sin_fechas(k, en, estado=""):
    """Un cierre sin decir cuándo, o un tramo de fechas sin su año."""
    if (
        CERRADO.search(en)
        and (k.startswith("P") or estado == "cierre anunciado")
        and not FECHA.search(en)
    ):
        return "cierre sin sus fechas"
    if TRAMO.search(en) and not re.search(
        r"\b20\d\d\b|\byear not|\bnot \w+ (?:the|a|any) year\b|\bno year\b|\bwithout (?:the|a) year\b",
        en,
    ):
        return "fechas sin su año"
    return ""


def poner_fechas(k, en, es, estado=""):
    """Si nadie ha dado con las fechas o el año, el texto lo dice."""
    nota = {"cierre sin sus fechas": SIN_FECHAS, "fechas sin su año": SIN_ANO}.get(
        sin_fechas(k, en, estado)
    )
    if not nota:
        return en, es
    return tuple(t.rstrip().removesuffix(".") + n + "." for t, n in zip((en, es), nota))


GRATIS = re.compile(
    r"grat[uüù][iï]|gr[aá]tis|\bfree\b(?!\s+(?:tour|visit|time|access))|kostenlos|kostenfrei"
    r"|zdarma|zadarmo|brezplač|besplat|bezpłat|bezplat|ingyen|ilmai|tasuta|nemokam|doako"
    r"|ücretsiz|δωρεάν|бесплат|безкоштов|безплат|無料|免费|免費|무료|okeypis|ókeypis",
    re.IGNORECASE,
)
BORRADOR = {"contradicciones", "omisiones"}


def invalido(k, x, items=()):
    if k == "identidad":
        return defecto(x, IDENTIDAD)
    if k == "borrador":
        if not isinstance(x, dict) or set(x) != BORRADOR:
            return "campos incorrectos"
        for c in x["contradicciones"]:
            if (
                not isinstance(c, dict)
                or set(c) != {"claves", "conserva", "motivo"}
                or not isinstance(c["claves"], list)
                or not set(c["claves"]) <= set(items)
                or not isinstance(c["conserva"], str)
                or c["conserva"] not in {"", *c["claves"]}
            ):
                return "contradicción mal escrita"
        for o in x["omisiones"]:
            if (
                not isinstance(o, dict)
                or set(o) != {"en", "es", "cita"}
                or not all(isinstance(s, str) and s.strip() for s in o.values())
            ):
                return "omisión mal escrita"
        return ""
    campos = FRASE if k.startswith("S") else PRACTICO
    if not isinstance(x, dict) or set(x) != campos:
        return "campos incorrectos"
    if not all(isinstance(s, str) for c, s in x.items() if c != "uso"):
        return "campos incorrectos"
    return defecto(x["uso"], ACTIVIDAD)


CONTROLES = ("identidad", "borrador")


def valida_revision(v, items, textos=None, piden=None):
    """Reparo para pedir otra respuesta. Con `textos`, también si alguna cita no es literal.
    `piden` son los controles de esta respuesta si la ficha se audita por partes."""
    piden = [*CONTROLES, *items] if piden is None else piden
    if not isinstance(v, dict) or not set(piden) <= set(v):
        return "faltan controles"
    for k in piden:
        x = v[k]
        if motivo := invalido(k, x, items):
            return f"{motivo} en {k}"
        if (
            k.startswith("P")
            and isinstance(items, dict)
            and items[k].get("campo") in {"horario", "precio", "reserva"}
            and x["uso"]["estado"] == "no aplica"
        ):
            return f"un horario, precio o reserva habla de hoy: revisa uso en {k}"
        if k == "borrador":
            continue
        if textos is not None and (
            malas := citas_ausentes(x if k == "identidad" else x["uso"], textos)
        ):
            return f"{', '.join(malas)} de {k} no es copia literal de una página"
        if textos is not None and k == "identidad":
            if x["donde"].strip() and not literal(x["donde"], *textos):
                return "donde no es copia literal de una página"
            for campo in ("sujeto", "clase"):
                if x[campo].strip() and not literal(x[campo], x["cita"]):
                    return f"{campo} de {k} no es copia literal de su cita"
            if x["nombre"].strip() and not literal(x["nombre"], *textos):
                return f"nombre de {k} no es copia literal de una página"
    return ""


def sanear(v, items):
    """Cada control vale por sí solo: uno inválido deja en duda su frase o el lugar, no el resto."""
    v = v if isinstance(v, dict) else {}
    out = {}
    for k in [*CONTROLES, *items]:
        motivo = invalido(k, v.get(k), items)
        out[k] = (
            {"invalido": "respuesta de control inválida: " + motivo} if motivo else v[k]
        )
    return out


def motivos(v):
    if "invalido" in v:
        return [v["invalido"]]
    if set(v) == BORRADOR:
        return []
    if "naturaleza" in v:
        v = {"reparo": v["reparo"]}
    return [
        f"{k}: {s.strip()}"
        for k, s in v.items()
        if isinstance(s, str)
        and not k.startswith("aviso_")
        and k not in {"en", "es"}
        and s.strip()
    ]


# Cuando un cierre no se ha podido confirmar o explicar, el visitante se entera al menos de que lo mire.
PRUDENTE = (
    "It may be closed or restricted at times: check before you go.",
    "Puede estar cerrado o tener el acceso limitado: compruébalo antes de ir.",
)


def contradichas(v, vivas):
    """Claves que se retiran porque el borrador diría dos cosas incompatibles. {clave: motivo}"""
    fuera = {}
    for c in v.get("contradicciones", []):
        juntas = [k for k in c["claves"] if k in vivas and k not in fuera]
        if len(juntas) < 2:
            continue
        for k in juntas:
            if k != c["conserva"]:
                otras = ", ".join(x for x in juntas if x != k)
                fuera[k] = f"contradice a {otras}: {c['motivo']}"
    return fuera


def omision(o, textos):
    """El hecho que falta, con su cita copiada de la página, o None si no se puede comprobar."""
    for n, t in enumerate(textos):
        cita = exacta(o["cita"], t)
        if (
            cita
            and mismas_cifras(o["en"], o["es"])
            and cifras(o["en"]) <= cifras(con_meses(cita))
        ):
            return o | {"cita": cita, "indice": n}
    return None


def revisar_aviso(d, v, hoy):
    errores = motivos(v)
    if "invalido" in v:
        return errores
    en, es = v["aviso_en"].strip(), v["aviso_es"].strip()
    if not en or not es or not mismas_cifras(en, es):
        errores.append("aviso bilingüe incompleto")
    if d.get("fuente") not in {"official", "site"} or not del_lote(
        d.get("consultado"), hoy.isoformat()
    ):
        errores.append("sin comprobación primaria del día")
    evidencia = " ".join(
        [d["cita"], d.get("temporada") or ""]
        + [x["cita"] for x in d.get("condiciones", [])]
    )
    errores += restricciones(en, es, evidencia)
    # Un mes puede ir con número en la página y con nombre en el aviso.
    if not (
        cifras(d["valor"]) <= cifras(con_meses(en))
        and cifras(en) <= cifras(con_meses(evidencia))
    ):
        errores.append("cifras sin respaldo o valor omitido")
    for condicion in d.get("condiciones", []):
        if condicion.get("integrada"):
            continue
        if (
            not condicion.get("en")
            or condicion["en"].strip().casefold() not in en.casefold()
        ):
            errores.append("condición omitida del aviso")
    if not cifras(d.get("temporada") or "") <= cifras(con_meses(en)):
        errores.append("temporada incompleta")
    # «Visita libre» no es gratis: la propia página tiene que decir que no se paga.
    gratis = GRATIS.search(evidencia) and all(GRATIS.search(t) for t in (en, es))
    if d["campo"] == "precio" and not (gratis and d.get("que")):
        if not cifras(d["valor"]):
            errores.append("gratuidad sin alcance comprobado")
        M = [monedas(t) for t in (en, es, evidencia)]
        if not d.get("que") or len(M[0]) != 1 or M[0] != M[1] or not M[0] <= M[2]:
            errores.append("falta concepto o moneda inequívoca")
    if d["campo"] == "horario" and re.search(
        r"\b(mass|worship|restaurant|shop|cafe|office|library)\b",
        d.get("que", ""),
        re.IGNORECASE,
    ):
        errores.append("horario de un servicio")
    if not errores:
        d["aviso_en"], d["aviso_es"] = en, es
    return errores
