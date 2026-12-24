"""Separar el pasado del inmueble de los servicios que se le atribuyen hoy."""

import re

from sujeto import normal

USO = (
    r"(?:(?:is|remains|still is|continues to be) (?:today |currently |still |now )?(?:an? )?(?:active|working|functioning|operating|practising|in use|in operation)|(?:is|are) (?:still |currently |now )?used (?:as|for)|(?:remains|is) (?:a )?place of worship|"
    r"(?:continues to (?:host|hold|offer)|holds?|hosts?|offers?|celebrates?|provides?|conducts?) (?:regular |religious |daily |weekly |public |guided |sunday )*(?:services?|mass(?:es)?|worship|prayers?|concerts?|events?|tours?)|(?:services?|mass(?:es)?|worship|prayers?) (?:are|is|continue|take place)|"
    r"(?:church|cathedral|mosque|synagogue|chapel|temple) (?:remains|is still) open|(?:still|currently|today) (?:a |an )?(?:church|synagogue|mosque|museum|cathedral)|"
    r"continua (?:celebrando|ofreciendo)|sigue (?:abiert[ao]|funcionando|celebrando|ofreciendo)|mantiene el culto|se oficia|se imparte culto|culto regular|religious services continue|abiert[oa] (?:al culto|a los fieles)|in regular use|is still (?:a|an)|is now used|is in active use|is operational|is a functioning|offers worship|continues to function|still in use|still used|weekly worship|regular worship|daily mass|"
    r"active (?:church|synagogue|mosque|temple|monastery|cathedral)|active parish|active congregation|parroquia activa|se mantiene abierto|se mantiene abierta|presta servicio|permanece en uso|da misa|se ofician misas|se sigue utilizando|aun se celebra|aun funciona|sigue siendo (?:una? )?(?:iglesia|museo|sinagoga|templo)|"
    r"(?:holds?|hosts?) (?:a |an )?(?:weekly |daily )?mass|open (?:to the public|for worship)|welcomes visitors|receives visitors|(?:still |currently |now )?(?:operates|functions|serves) as|(?:is|has been) (?:now |currently )?(?:home to|in use)|"
    r"(?:es|sigue siendo|permanece|continua|sigue|esta) (?:hoy |actualmente )?(?:un[a]? )?(?:lugar de culto|en (?:uso|activo|funcionamiento)|activ[ao]|abiert[ao] al publico)|"
    r"(?:mantiene|ofrece|celebra|acoge|alberga|organiza|hay|se celebran?) (?:aun |todavia )?(?:misas?|servicios religiosos|cultos?|oraciones|conciertos|eventos|visitas guiadas)|abiert[ao] al culto|(?:funciona|sirve|se utiliza|se usa|opera) (?:como|para)|recibe visitantes|"
    r"(?:church|temple|synagogue|mosque|museum|abbey|monastery|cathedral) (?:is )?(?:still )?(?:active|in use)|(?:iglesia|templo|sinagoga|mezquita|museo|abadia|monasterio|catedral) (?:en activo|activ[ao]|en uso|en funcionamiento))"
)


OTROS = r"has (?:since |subsequently )?(?:operated|served|functioned)|currently houses|works as|alberga actualmente|sirve de|is now a|es actualmente|se celebran|continues to operate|continua en activo"
SERVICIOS = {
    "funcion": r"en activo|activ[ao]|active|functioning|operational|en funcionamiento|en uso|in use",
    "misa": r"mass(?:es)?|misas?",
    "culto": r"worship|culto|religious services|servicios religiosos|services|prayers|oraciones",
    "conciertos": r"concerts?|conciertos?",
    "visitas": r"guided tours?|visitas guiadas|fuhrungen",
    "eventos": r"cultural events|actividades culturales|kulturelle veranstaltungen",
    "museo": r"museum|museo",
    "apertura": r"open to the public|abiert[ao] al publico",
}
NEGACION = r"no longer|not currently|no services|does not|cancelled|closed permanently|ceased|deconsecrated|desacralizad[oa]|ya no|no se|suspendid[oa]s?|clausurad[ao]|sin culto|ceased operations|moved to|relocated"


def clase(t):
    servicios = {k for k, v in SERVICIOS.items() if re.search(r"\b(?:" + v + r")\b", t)}
    if not servicios:
        for rol, patron in (
            ("iglesia", r"church|iglesia"),
            ("abadia", r"abbey|abadia"),
            ("monasterio", r"monastery|monasterio"),
            ("sinagoga", r"synagogue|sinagoga"),
            ("mezquita", r"mosque|mezquita"),
        ):
            if re.search(
                r"\b(?:as|como|still|siendo|now) (?:a |an |una? )?(?:"
                + patron
                + r")\b",
                t,
            ):
                servicios.add(rol)
    return servicios


def actividad(en, es, *, nombre="", paginas=None, hoy="", citas=()):
    textos = [normal(x) for x in (en, es)]
    marca = r"\b(?:" + USO + "|" + OTROS + r")\b"
    if not any(re.search(marca, t) for t in textos):
        return ""
    error = "uso actual pendiente de confirmación institucional del mismo lugar"
    if not nombre or not hoy or not citas or not paginas:
        return error
    servicio = clase(textos[0])
    if not servicio or servicio != clase(textos[1]):
        return error
    for patron in (
        r"daily|diari[ao]s?|cada dia",
        r"weekly|semanal(?:es)?|cada semana",
        r"sunday|domingos?",
    ):
        if bool(re.search(patron, textos[0])) != bool(re.search(patron, textos[1])):
            return error
    if any(re.search(r"\b(?:" + NEGACION + r")\b", t) for t in textos):
        return error
    nombre = normal(nombre)
    confirmado = False
    for p in paginas.values():
        if p.get("nombre") and normal(p["nombre"]) != nombre:
            continue
        if (
            not p.get("actual")
            or (p.get("fecha") or "")[:10] != hoy
            or not p.get("url")
        ):
            continue
        lineas = list(p.get("lineas", {}).values())
        # La página marcada actual ya tiene identidad, autoridad y día verificados.
        # Una lista del propio operador puede no repetir su nombre en cada fila.
        if "visitas" in servicio and all(c in lineas for c in citas):
            q = normal(" ".join(citas))
            if (
                servicio == clase(q)
                and re.match(
                    r"^(?:visitas guiadas |guided tours |im (?:\w+ ){0,3}schloss werden fuhrungen angeboten )",
                    q,
                )
                and not re.search(
                    r"\b(?:other|nearby|another|otro|otra|vecino|vecina|nachbar|closed permanently|suspended|suspendidas|canceladas|abgesagt|cancelled|no tours|no hay)\b",
                    normal(" ".join(lineas)),
                )
            ):
                confirmado = True
        sujeto = False
        encabezado = False
        for s in lineas:
            t = normal(s)
            if not t:
                continue
            if s.lstrip().startswith("#") or t == nombre:
                encabezado = t == nombre
                sujeto = encabezado
                continue
            if (
                sujeto
                and re.match(
                    r"^(?:it |this site |the building |este lugar |el edificio |all services |services |las misas |worship )",
                    t,
                )
                and re.search(r"\b(?:" + NEGACION + r")\b", t)
            ):
                return error
            sujeto = any(
                t.startswith(pre + nombre + " ") for pre in ("", "the ", "el ", "la ")
            )
            if (
                not sujeto
                and encabezado
                and re.match(
                    r"^(?:we |our |it |this |the (?:abbey|church|museum|building|theatre) |mass |services |concerts |se celebran |la (?:iglesia|abadia) |el (?:museo|teatro) )",
                    t,
                )
            ):
                sujeto = True
            if not sujeto:
                continue
            if re.search(
                r"\b(?:"
                + NEGACION
                + r"|is permanently closed|permanently closed|has closed|closed for worship|suspends|stopped holding|has stopped|no concerts|no mass|no worship|dejo de|ya no ofrece)\b",
                t,
            ):
                return error
            if (
                not any(
                    c.strip() and c.strip() in s and servicio == clase(normal(c))
                    for c in citas
                )
                or not re.search(marca, t)
                or servicio != clase(t)
            ):
                continue
            if re.search(
                r"\b(?:nearby|next door|near|beside|cerca de|junto a|another|otro|otra|previously|formerly|until|hasta)\b",
                t,
            ):
                continue
            if not any(t == v for v in textos):
                if not any(
                    re.search(marca, normal(c))
                    and normal(c) in t
                    and servicio == clase(normal(c))
                    for c in citas
                ):
                    continue
                if any(
                    bool(re.search(pat, t)) != bool(re.search(pat, textos[0]))
                    for pat in (
                        r"daily|diari[ao]s?|cada dia",
                        r"weekly|semanal(?:es)?|cada semana",
                        r"sunday|domingos?",
                    )
                ):
                    continue
                if re.search(
                    r"\b(?:formerly|historically|not|if|except|only|excepto|salvo|solo|antes|previously|hasta|until|during)\b",
                    t,
                ):
                    continue
                if set(re.findall(r"\d+", t)) != set(re.findall(r"\d+", textos[0])):
                    continue
            confirmado = True
    return "" if confirmado else error


def contexto_fuentes(l, pags, hoy):
    paginas = {}
    for p, t in pags:
        etiqueta = normal(l["name"])
        coincide = any(
            normal(s) == etiqueta
            or normal(s).startswith(
                (
                    etiqueta + " ",
                    "the " + etiqueta + " ",
                    "la " + etiqueta + " ",
                    "el " + etiqueta + " ",
                )
            )
            for s in t.split("\n")
        )
        clave = "a" + str(p["n"])
        fecha = p.get("leida") or ""
        paginas[clave] = {
            "nombre": l["name"],
            "fecha": fecha,
            "url": p["url"],
            "actual": bool(
                p.get("fuente") in {"official", "site"}
                and fecha[:10] == hoy
                and p.get("url")
                and p.get("nombra_el_lugar") is not False
                and (coincide or p.get("nombra_el_lugar") is True)
                and not p.get("varios_lugares")
                and not p.get("cortada")
            ),
            "lineas": {f"{clave}:{j}": s for j, s in enumerate(t.split("\n"), 1)},
        }
    return {"nombre": l["name"], "hoy": hoy, "paginas": paginas}
