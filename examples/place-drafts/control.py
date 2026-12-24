"""Contrato de revisión final. Una omisión nunca equivale a aprobación."""

import re

from contraste import restricciones
from dictamen import ACTIVIDAD, IDENTIDAD, citas_ausentes, defecto
from texto import cifras, del_lote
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


def invalido(k, x):
    if k == "identidad":
        return defecto(x, IDENTIDAD)
    campos = FRASE if k.startswith("S") else PRACTICO
    if not isinstance(x, dict) or set(x) != campos:
        return "campos incorrectos"
    if not all(isinstance(s, str) for c, s in x.items() if c != "uso"):
        return "campos incorrectos"
    return defecto(x["uso"], ACTIVIDAD)


def valida_revision(v, items, textos=None):
    """Reparo para pedir otra respuesta. Con `textos`, también si alguna cita no es literal."""
    if not isinstance(v, dict) or not {"identidad", *items} <= set(v):
        return "faltan controles"
    for k in ["identidad", *items]:
        x = v[k]
        if motivo := invalido(k, x):
            return f"{motivo} en {k}"
        if textos is not None and (
            malas := citas_ausentes(x if k == "identidad" else x["uso"], textos)
        ):
            return f"{', '.join(malas)} de {k} no es copia literal de una página"
    return ""


def sanear(v, items):
    """Cada control vale por sí solo: uno inválido deja en duda su frase o el lugar, no el resto."""
    v = v if isinstance(v, dict) else {}
    out = {}
    for k in ["identidad", *items]:
        motivo = invalido(k, v.get(k))
        out[k] = (
            {"invalido": "respuesta de control inválida: " + motivo} if motivo else v[k]
        )
    return out


def motivos(v):
    if "invalido" in v:
        return [v["invalido"]]
    if "naturaleza" in v:
        v = {"reparo": v["reparo"]}
    return [
        f"{k}: {s.strip()}"
        for k, s in v.items()
        if isinstance(s, str) and not k.startswith("aviso_") and s.strip()
    ]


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
    if not cifras(d["valor"]) <= cifras(en) <= cifras(evidencia):
        errores.append("cifras sin respaldo o valor omitido")
    for condicion in d.get("condiciones", []):
        if (
            not condicion.get("en")
            or condicion["en"].strip().casefold() not in en.casefold()
        ):
            errores.append("condición omitida del aviso")
    if not cifras(d.get("temporada") or "") <= cifras(en):
        errores.append("temporada incompleta")
    if d["campo"] == "precio":
        if not cifras(d["valor"]):
            errores.append("gratuidad sin alcance comprobado")
        moneda = r"€|£|¥|\b(?:EUR|GBP|USD|CAD|CHF|AUD|JPY|MXN|DKK|SEK|NOK|PLN)\b"
        monedas = [set(re.findall(moneda, t)) for t in (en, es, evidencia)]
        if (
            not d.get("que")
            or len(monedas[0]) != 1
            or monedas[0] != monedas[1]
            or not monedas[0] <= monedas[2]
        ):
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
