"""Restricciones que deben sobrevivir en ambos idiomas y en el registro final."""

import re

from actividad import actividad
from afirmaciones import filtrar, huellas
from alcance import bloqueo, proteger
from condiciones import vigilar
from texto import cifras, norma
from verifica import romanos


def restricciones(en, es, evidencia):
    errores = []
    if motivo := actividad(en, es):
        errores.append(motivo)
    cita = evidencia.casefold()
    # Un uso continuado exige comprobación institucional aparte. Retener para revisión.
    uso = r"\b(?:has (?:since |subsequently )?(?:operated|served|functioned)|(?:operates|functions|serves) as|currently houses|works as|funciona como|alberga actualmente|sirve de|se utiliza como|is now a|es actualmente)\b"
    if re.search(uso, en + " " + es, re.IGNORECASE):
        errores.append("uso actual pendiente de confirmación institucional")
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


def comprobar_par(x, paginas, hoy):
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
    return restricciones(x["en"], x["es"], q)


def aplicar(entrada, propuesta, hoy):
    """Genera a la vez texto y registro por clave. Conserva los motivos fuera del texto."""
    if bloqueo(entrada):
        return proteger(entrada, {})
    incluidos = {}
    descartes = {}
    vetos = set(entrada.get("vetos", []))
    duda = propuesta["duda"].strip()
    for key, (es, en, citas) in entrada["items"].items():
        errores = restricciones(en, es, " ".join(citas))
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
        errores = comprobar_par(x, entrada["paginas"], hoy)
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
