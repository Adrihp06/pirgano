"""Contrato de revisión final. Una omisión nunca equivale a aprobación."""

import re

from contraste import restricciones
from texto import cifras
from verifica import mismas_cifras

IDENTIDAD = {"objeto", "tipo", "categoria", "alcance", "cita"}
FRASE = {"en", "es", "utilidad", "vigencia"}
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
}


def valida_revision(v, items):
    if not isinstance(v, dict) or set(v) != set(items) | {"identidad"}:
        return "faltan controles"
    for k, x in v.items():
        required = (
            IDENTIDAD if k == "identidad" else FRASE if k.startswith("S") else PRACTICO
        )
        if (
            not isinstance(x, dict)
            or set(x) != required
            or not all(isinstance(s, str) for s in x.values())
        ):
            return "campos incorrectos en " + k
    return ""


def motivos(v):
    return [
        f"{k}: {s.strip()}"
        for k, s in v.items()
        if ("objeto" not in v or k not in {"categoria", "alcance", "cita"})
        and not k.startswith("aviso_")
        and s.strip()
    ]


def revisar_aviso(d, v, hoy, *, contexto=None):
    errores = motivos(v)
    en, es = v["aviso_en"].strip(), v["aviso_es"].strip()
    if not en or not es or not mismas_cifras(en, es):
        errores.append("aviso bilingüe incompleto")
    if (
        d.get("fuente") not in {"official", "site"}
        or d.get("consultado") != hoy.isoformat()
    ):
        errores.append("sin comprobación primaria del día")
    evidencia = " ".join(
        [d["cita"], d.get("temporada") or ""]
        + [x["cita"] for x in d.get("condiciones", [])]
    )
    errores += restricciones(en, es, evidencia, **(contexto or {}))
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
