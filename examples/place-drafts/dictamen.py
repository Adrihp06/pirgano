"""Contrato del dictamen del modelo y lo que el código puede comprobar de él.

El modelo decide qué es el sujeto y si una actividad sigue vigente. El código exige que
las palabras en que se apoya estén en las páginas guardadas, que nombren el lugar pedido
y que la página sea del operador y se haya leído con el lote. Todo lo demás es duda."""

import re
from urllib.parse import unquote, urlsplit

from texto import casa, del_lote, literal, norma, palabras

NATURALEZA = {
    "objeto físico",
    "obra",
    "organización o negocio",
    "otra cosa",
    "no consta",
}
RESPUESTA = {"sí", "no", "no consta"}
USO = {"vigente", "cesado", "cierre anunciado", "no consta", "no aplica"}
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
    "discrepancias": None,
}
ACTIVIDAD = {"hoy": None, "estado": USO, "apoyo": None, "cierre": None}
CERCA = 1.0  # km entre el punto pedido y el de la entidad


def defecto(v, contrato):
    if not isinstance(v, dict) or set(v) != set(contrato):
        return "campos incorrectos"
    for k, admitidos in contrato.items():
        if not isinstance(v[k], str) or (admitidos and v[k] not in admitidos):
            return "valor no admitido en " + k
    if "hoy" in contrato and bool(v["hoy"].strip()) == (v["estado"] == "no aplica"):
        return "hoy y estado no concuerdan"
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


def pariente(a, b):
    """Comparten alguna palabra propia, o `a` es la sigla de `b`."""
    sigla = "".join(c for c in a if c.isupper())
    return bool(set(palabras(a)) & set(palabras(b))) or (
        len(sigla) > 1 and sigla.endswith("".join(w[0] for w in palabras(b)).upper())
    )


def cerca(identidad):
    d = (identidad or {}).get("distance_km")
    return isinstance(d, (int, float)) and d <= CERCA


def aviso_tipo(lugar, v):
    """El tipo del catálogo no encaja con lo que dicen las páginas. Se avisa, no bloquea."""
    if not v or v.get("tipo", "sí") == "sí":
        return ""
    return f"el catálogo pide {lugar.get('type')} y las páginas describen: {v.get('clase', '').strip()}"


def prueba(lugar, identidad, v, textos, *, titulos=(), urls=(), registro=None):
    """'' si el dictamen acredita el objeto pedido. Si no, el motivo de la duda."""
    if motivo := defecto(v, IDENTIDAD):
        return "dictamen de identidad inválido: " + motivo
    for campo, bueno in (
        ("naturaleza", "objeto físico"),
        ("existe", "sí"),
        ("mismo", "sí"),
    ):
        if v[campo] != bueno:
            return f"{campo}: {v[campo]}" + (
                f" ({v['reparo'].strip()})" if v["reparo"].strip() else ""
            )
    if v["reparo"].strip():
        return v["reparo"].strip()
    if v["tipo"] != "sí" and not cerca(identidad):
        return "el tipo no encaja y el punto no confirma que sea el mismo lugar"
    if not literal(v["clase"], v["cita"]):
        return "la clase no está en la cita"
    if v["sujeto"].strip() and not literal(v["sujeto"], v["cita"]):
        return "el sujeto no está en la cita"
    nombres = conocidos(lugar, identidad)
    articulos = set(((identidad or {}).get("wikipedia") or {}).values())
    mismo_nombre = any(casa(v["nombre"], n) for n in nombres)
    for indice, texto in enumerate(textos):
        if not literal(v["cita"], texto):
            continue
        titulo = titulos[indice : indice + 1]
        # El artículo de la propia entidad trata de ella la llame como la llame.
        propio = bool(urls[indice : indice + 1]) and urls[indice] in articulos
        if not literal(v["nombre"], texto, *titulo) and not (
            # Una página interior puede abreviar el nombre que otra da entero.
            (propio or (mismo_nombre and titulo and pariente(titulo[0], v["nombre"])))
            and literal(v["nombre"], *textos, *titulos)
        ):
            return "la página no contiene el nombre dado"
        # Una sigla o una variante valen si la misma página da también el nombre pedido.
        if not (mismo_nombre or propio) and not any(
            pariente(v["nombre"], n)
            and literal(n, texto, *titulos[indice : indice + 1])
            for n in nombres
        ):
            return "la página nombra el lugar de otra forma: " + v["nombre"]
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
    if v["estado"] == "cierre anunciado":
        # El texto ya advierte del cierre. Basta que una página lo diga.
        todo = ["\n".join(p["lineas"].values()) for p in paginas.values()]
        return "" if literal(v["apoyo"], *todo) else "cierre sin cita"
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
        titulo = p.get("titulo") or ""
        cuerpo = norma(titulo + "\n" + t)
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
                    # «Casa Museo María Pita» por «Casa Museo de María Pita».
                    or any(
                        casa(titulo, n)
                        or len(set(palabras(titulo)) & set(palabras(n))) > 1
                        for n in nombres
                    )
                )
                and (
                    not p.get("varios_lugares")
                    or any(casa(p.get("titulo"), n) for n in conocidos(l, identidad))
                )
                and not p.get("cortada")
            ),
            "lineas": {f"{clave}:{j}": s for j, s in enumerate(t.split("\n"), 1)},
        }
    return paginas
