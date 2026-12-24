"""Restricciones que deben sobrevivir en ambos idiomas y en el registro final."""

import re

from actividad import actividad
from afirmaciones import filtrar, huellas
from alcance import bloqueo, proteger
from condiciones import vigilar
from texto import cifras, norma
from verifica import romanos


def restricciones(en, es, evidencia, **contexto):
    errores = []
    if motivo := actividad(en, es, **contexto):
        errores.append(motivo)
    cita = evidencia.casefold()
    if re.search(
        r"geräumt|gestreut|own risk|propio riesgo|propia responsabilidad|eigene verantwortung|not gritted",
        cita,
    ):
        requisitos = [
            (
                r"geräumt|clear",
                r"not cleared|neither cleared|no snow removal|not .*clear",
                r"no se (?:despeja|limpia|retira|quita)|sin (?:limpieza|retirada)",
            ),
            (
                r"gestreut|gritt",
                r"gritt|salted|treated|sanded",
                r"sal\b|arena|tratad|se trata|esparce",
            ),
            (
                r"schuhwerk|footwear",
                r"(?:suitable|proper|appropriate) (?:footwear|shoes)",
                r"calzado (?:apropiado|adecuado)",
            ),
            (
                r"eigene verantwortung|own risk|propio riesgo|propia responsabilidad",
                r"own (?:risk|responsibility)",
                r"propio riesgo|propia responsabilidad|responsabilidad propia|su responsabilidad",
            ),
        ]
        for trigger, eng, spa in requisitos:
            if re.search(trigger, cita) and not (
                re.search(eng, en, re.IGNORECASE) and re.search(spa, es, re.IGNORECASE)
            ):
                errores.append("advertencia incompleta")
                break
    # Vincular la franja al día concreto, no al conjunto de cifras de la frase.
    for day, period, other in re.findall(
        r"\b(\d{1,2})\s+(pomeriggio|mattina|afternoon|morning|tarde|mañana)\s+(?:e|y|and)\s+(\d{1,2})\b",
        cita,
    ):
        pm = period in {"pomeriggio", "afternoon", "tarde"}
        for s, part, full in [
            (
                en,
                "afternoon" if pm else "morning",
                r"all day|whole day|entire day|full day",
            ),
            (
                es,
                "tarde" if pm else "mañana",
                r"todo el día|día completo|durante todo el",
            ),
        ]:

            def ligado(token, d, s=s):
                return re.search(
                    rf"(?:{token})\s+(?:(?:of|on|del|el|de)\s+)*0?{int(d)}\b|\b0?{int(d)}\s+(?:{token})\b",
                    s,
                    re.IGNORECASE,
                )

            if not ligado(part, day) or not ligado(full, other):
                errores.append("día completo o franja sin identificar")
    return errores


def comprobar_registro(publicados, excluidos):
    if set(publicados) & set(excluidos):
        raise ValueError("un elemento figura a la vez como excluido y publicado")


def comprobar_par(x, paginas, hoy, nombre=""):
    keys = x["pruebas"]
    ids = {k.split(":")[0] for k in keys}
    if len(ids) != 1 or not ids <= paginas.keys():
        return ["referencia no unívoca"]
    p = paginas[next(iter(ids))]
    if not set(keys) <= p["lineas"].keys():
        return ["línea desconocida"]
    if x["bloque"] == "aviso" and (not p["actual"] or p["fecha"][:10] != hoy):
        return ["sin consulta actual"]
    q = "\n".join(p["lineas"][k] for k in keys)
    if (
        not (cifras(x["es"]) | romanos(x["es"]))
        == (cifras(x["en"]) | romanos(x["en"]))
        <= (cifras(q) | romanos(q))
    ):
        return ["cifras"]
    return restricciones(
        x["en"],
        x["es"],
        q,
        nombre=nombre,
        paginas=paginas,
        hoy=hoy,
        citas=[p["lineas"][k] for k in keys],
    )


def aplicar(entrada, propuesta, hoy):
    """Genera a la vez texto y registro por clave. Conserva los motivos fuera del texto."""
    if bloqueo(entrada):
        return proteger(entrada, {})
    incluidos = {}
    descartes = {}
    vetos = set(entrada.get("vetos", []))
    duda = propuesta["duda"].strip()
    for key, (es, en, citas) in entrada["items"].items():
        errores = restricciones(
            en,
            es,
            " ".join(citas),
            nombre=entrada["nombre"],
            paginas=entrada["paginas"],
            hoy=hoy,
            citas=citas,
        )
        if key in propuesta["quitar"]:
            errores.append(propuesta["quitar"][key] or "retirado en contraste")
        if duda or errores:
            descartes[key] = [duda] if duda else errores
            vetos.update(huellas({"es": es, "en": en}))
        else:
            incluidos[key] = {"es": es, "en": en, "citas": citas}
            if key.startswith("P") and citas:
                urls = {
                    p["url"]
                    for p in entrada["paginas"].values()
                    if p.get("actual")
                    and all(
                        norma(c) in norma(" ".join(p["lineas"].values())) for c in citas
                    )
                }
                if len(urls) == 1:
                    incluidos[key]["url"] = urls.pop()
    for i, x in enumerate(propuesta["agregar"], 1):
        key = f"N{i}"
        if re.search(
            r"\b(?:horario|entrada gratuita|entrada al museo es gratuita|últim[oa] (?:acceso|entrada)|cierra|visitas guiadas|teléfono|parking|admission|opening hours|tickets?|wheelchair|sillas? de ruedas)\b|[€£]",
            x["en"] + " " + x["es"],
            re.IGNORECASE,
        ):
            x = x | {"bloque": "aviso"}
        errores = comprobar_par(x, entrada["paginas"], hoy, entrada["nombre"])
        if duda or errores:
            descartes[key] = [duda] if duda else errores
            continue
        p = entrada["paginas"][x["pruebas"][0].split(":")[0]]
        incluidos[key] = dict(
            x,
            url=p["url"],
            fecha=p["fecha"],
            citas=[p["lineas"][k] for k in x["pruebas"]],
        )
    comprobar_registro(incluidos, descartes)
    return proteger(
        entrada,
        {
            "incluidos": incluidos,
            "dia_revision": hoy,
            "descartes": descartes,
            "duda": duda,
            "pendiente": propuesta["pendiente"],
            "vetos": sorted(vetos),
        },
    )


def cerrar(resultado, control, paginas=None):
    """Aplica el segundo pase. El registro sale de los pares supervivientes."""
    if bloqueo(resultado):
        return proteger(resultado, resultado)
    actuales = resultado["incluidos"]
    if set(control) != set(actuales) or not all(
        isinstance(s, str) for s in control.values()
    ):
        raise ValueError("control bilingüe incompleto")
    bajas = {k: [v] for k, v in control.items() if v.strip()}
    # Una jornada sin su excepción cambiaría el significado del aviso.
    if any(
        re.search(
            r"cerrad|cierre|closed|closure",
            actuales[k]["es"] + " " + actuales[k]["en"],
            re.IGNORECASE,
        )
        for k in bajas
    ):
        for k, x in actuales.items():
            if (k.startswith("P") or x.get("bloque") == "aviso") and re.search(
                r"horario|abre |abierto|open(?:s|ing)? |last entry|última entrada|\bopen\b",
                x["en"] + " " + x["es"],
                re.IGNORECASE,
            ):
                bajas.setdefault(k, ["recomprobar al retirar un cierre"])
    incluidos = {k: x for k, x in actuales.items() if k not in bajas}
    registro = resultado["descartes"] | bajas
    vetos = set(resultado.get("vetos", []))
    for k in bajas:
        vetos.update(huellas(actuales[k]))
    resultado = resultado | {"vetos": sorted(vetos)}
    comprobar_registro(incluidos, registro)
    return vigilar(
        filtrar(resultado | {"incluidos": incluidos, "descartes": registro}, paginas),
        paginas,
    )


def completar_aviso(resultado, paginas, hoy, hallazgo, propuesta, control, clave):
    """Solo añade el par comprobado, conservando el veto al original incompleto."""
    from condiciones import anclado, pendientes

    if (
        bloqueo(resultado)
        or not resultado.get("incluidos")
        or hallazgo not in pendientes(paginas, resultado["incluidos"])
    ):
        return resultado
    if clave in resultado["incluidos"] or clave in resultado["descartes"]:
        return resultado
    clase = hallazgo["clase"]
    if control != {clase: ""} or clase not in ("movilidad", "justificante"):
        return resultado
    p = paginas[hallazgo["pagina"]]
    keys = propuesta.get("pruebas", [])
    if not keys or hallazgo["linea"] not in keys or not set(keys) <= p["lineas"].keys():
        return resultado
    par = {k: propuesta[k] for k in ("es", "en", "pruebas")}
    par.update(
        bloque="aviso",
        url=p["url"],
        fecha=p["fecha"],
        citas=[p["lineas"][k] for k in keys],
    )
    if not anclado(hallazgo, par, p) or comprobar_par(
        par, paginas, hoy, resultado["nombre"]
    ):
        return resultado
    if set(huellas(par)) & set(resultado.get("vetos", [])):
        return resultado
    if clase == "movilidad":
        for patron, es, en in [
            (r"footbridge|bridge", r"puente", r"bridge"),
            (r"steps", r"escalones|peldanos", r"steps"),
            (r"wheelchairs", r"sillas? de ruedas", r"wheelchairs?"),
            (r"latched", r"pestillo", r"latched"),
        ]:
            from sujeto import normal

            for k, s in hallazgo["contexto"].items():
                if re.match(
                    r"^(?:entry to|entrance to|access to|entrada a|acceso a) (?:the |la |el )?(?:\w+ ){0,3}(?:shop|cafe|restaurant|tienda|cafeteria)\b",
                    normal(s),
                ):
                    continue
                if re.search(patron, normal(s)) and (
                    k not in keys
                    or not re.search(es, normal(par["es"]))
                    or not re.search(en, normal(par["en"]))
                ):
                    return resultado
    return vigilar(
        resultado | {"incluidos": resultado["incluidos"] | {clave: par}}, paginas
    )
