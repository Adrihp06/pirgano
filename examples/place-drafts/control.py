"""Contrato de revisión final. Una omisión nunca equivale a aprobación."""

import re

from contraste import restricciones
from dictamen import ACTIVIDAD, IDENTIDAD, citas_ausentes, defecto
from texto import cifras, con_meses, del_lote, exacta, literal
from verifica import mismas_cifras

FRASE = {"reparo_en", "reparo_es", "reparo_utilidad", "arreglo_es", "uso"}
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
        if isinstance(s, str) and not k.startswith(("aviso_", "arreglo_")) and s.strip()
    ]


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
