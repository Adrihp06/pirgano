"""Contrato del dictamen del modelo y lo que el código puede comprobar de él.

El modelo decide qué es el sujeto y si una actividad sigue vigente. El código exige que
las palabras en que se apoya estén en las páginas guardadas, que nombren el lugar pedido
y que la página sea del operador y se haya leído con el lote. Todo lo demás es duda."""

import re
from urllib.parse import unquote, urlsplit

from texto import casa, del_lote, literal, norma

NATURALEZA = {
    "objeto físico",
    "obra",
    "organización o negocio",
    "otra cosa",
    "no consta",
}
RESPUESTA = {"sí", "no", "no consta"}
USO = {"vigente", "cesado", "no consta", "no aplica"}
IDENTIDAD = {
    "cita": None,
    "sujeto": None,
    "nombre": None,
    "clase": None,
    "naturaleza": NATURALEZA,
    "existe": RESPUESTA,
    "mismo": RESPUESTA,
    "tipo": RESPUESTA,
    "reparo": None,
}
ACTIVIDAD = {"estado": USO, "apoyo": None, "cierre": None}


def defecto(v, contrato):
    if not isinstance(v, dict) or set(v) != set(contrato):
        return "campos incorrectos"
    for k, admitidos in contrato.items():
        if not isinstance(v[k], str) or (admitidos and v[k] not in admitidos):
            return "valor no admitido en " + k
    return ""


def conocidos(lugar, identidad):
    """Nombres del catálogo y de la entidad asignada, con los títulos de sus artículos."""
    a = lugar.get("aliases") or {}
    i = identidad or {}
    nombres = [lugar.get("name"), i.get("label")]
    for v in a.values() if isinstance(a, dict) else [a]:
        nombres += v if isinstance(v, list) else [v]
    for url in (i.get("wikipedia") or {}).values():
        titulo = unquote(urlsplit(url).path.removeprefix("/wiki/")).replace("_", " ")
        nombres.append(re.sub(r"\s*\([^()]*\)$", "", titulo))
    return [n for n in dict.fromkeys(nombres) if n]


def prueba(lugar, identidad, v, textos, *, titulos=(), registro=None):
    """'' si el dictamen acredita el objeto pedido. Si no, el motivo de la duda."""
    if motivo := defecto(v, IDENTIDAD):
        return "dictamen de identidad inválido: " + motivo
    for campo, bueno in (
        ("naturaleza", "objeto físico"),
        ("existe", "sí"),
        ("mismo", "sí"),
        ("tipo", "sí"),
    ):
        if v[campo] != bueno:
            return f"{campo}: {v[campo]}" + (
                f" ({v['reparo'].strip()})" if v["reparo"].strip() else ""
            )
    if v["reparo"].strip():
        return v["reparo"].strip()
    if not literal(v["clase"], v["cita"]):
        return "la clase no está en la cita"
    if v["sujeto"].strip() and not literal(v["sujeto"], v["cita"]):
        return "el sujeto no está en la cita"
    if not any(casa(v["nombre"], n) for n in conocidos(lugar, identidad)):
        return "la página nombra el lugar de otra forma: " + v["nombre"]
    for indice, texto in enumerate(textos):
        if not literal(v["cita"], texto):
            continue
        if not literal(v["nombre"], texto, *titulos[indice : indice + 1]):
            return "la página no contiene el nombre dado"
        if registro is not None:
            linea = next(
                (
                    n
                    for n, s in enumerate(texto.split("\n"), 1)
                    if norma(v["cita"]) in norma(s)
                ),
                0,
            )
            registro.update(
                {k: v[k] for k in ("sujeto", "nombre", "clase")},
                indice=indice,
                linea=linea,
            )
        return ""
    return "la cita no es literal"


def actividad(v, paginas, hoy):
    """'' si la frase no afirma un uso actual, o si el operador lo sostiene y nada lo desmiente."""
    if motivo := defecto(v, ACTIVIDAD):
        return "dictamen de uso inválido: " + motivo
    if v["estado"] == "no aplica":
        return ""
    if v["estado"] == "cesado" or v["cierre"].strip():
        return "uso cesado o contradicho: " + v["cierre"].strip()
    if v["estado"] != "vigente":
        return "uso actual sin confirmar"
    for p in paginas.values():
        if (
            p.get("actual")
            and p.get("url")
            and del_lote(p.get("fecha"), hoy)
            and literal(v["apoyo"], "\n".join(p["lineas"].values()))
        ):
            return ""
    return "uso actual sin página propia del lugar leída con el lote"


def citas_ausentes(v, textos):
    """Campos con una cita que no aparece en ninguna página. Sirve para pedir otra respuesta."""
    return [
        k
        for k in ("cita", "apoyo", "cierre")
        if v.get(k, "").strip() and not literal(v[k], *textos)
    ]


def contexto_fuentes(l, pags, hoy, identidad=None):
    nombres = [norma(n) for n in conocidos(l, identidad)]
    paginas = {}
    for p, t in pags:
        clave = "a" + str(p["n"])
        fecha = p.get("leida") or ""
        cuerpo = norma((p.get("titulo") or "") + "\n" + t)
        paginas[clave] = {
            "nombre": l["name"],
            "fecha": fecha,
            "url": p["url"],
            "actual": bool(
                p.get("fuente") in {"official", "site"}
                and del_lote(fecha, hoy)
                and p.get("url")
                and p.get("nombra_el_lugar") is not False
                and (
                    p.get("nombra_el_lugar") is True
                    or any(n in cuerpo for n in nombres)
                )
                and not p.get("varios_lugares")
                and not p.get("cortada")
            ),
            "lineas": {f"{clave}:{j}": s for j, s in enumerate(t.split("\n"), 1)},
        }
    return paginas
