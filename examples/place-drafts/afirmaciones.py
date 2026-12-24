"""Revisión conservadora de fragmentos terminados. Se retiene siempre el par completo."""

import re
from urllib.parse import urlsplit

from actividad import actividad
from alcance import firma
from texto import norma


def dominio(url):
    return (urlsplit(url).hostname or "").removeprefix("www.")


def revisar_par(par, pendiente="", operadores=(), tablas=(), **contexto):
    es, en = par["es"].casefold(), par["en"].casefold()
    texto = es + " " + en
    q = " ".join(par.get("citas", [])).casefold()
    dudas = pendiente.casefold()

    def hay(patron, s=texto):
        return bool(re.search(patron, s))

    errores = []
    if motivo := actividad(en, es, citas=par.get("citas", []), **contexto):
        errores.append(motivo)
    if hay(r"visita (?:libera|libre|lliure)|self.guided|unguided", q) and hay(
        r"free visits?|free tours?|visitas? gratuitas?|visitas? gratis"
    ):
        errores.append("visita autónoma traducida como gratuita")
    if hay(
        r"\b(?:vade\w*|forded|fording|ford the|cross the river|cruzar el río|river crossing)\b"
    ):
        errores.append("paso de riesgo sin revisión actual de permisos y seguridad")
    if hay(
        r"\b(?:horarios? de misas?|mass times?|mass schedule|times of mass|horas de culto|worship times?)\b"
    ):
        errores.append("servicio religioso sin validación independiente")
    if hay(r"(?:erup|volcan|volcán)") and hay(
        r"últim[ao]|más reciente|most recent|latest|last (?:major |known )?eruption"
    ):
        errores.append("actividad geológica relativa sin actualización especializada")
    if hay(
        r"\b(?:pertenece a|belongs to|is administered by|depends on|depende de|administrad[oa] por)\b"
    ) and hay(
        r"junta|council|municipal|ayuntamiento|parish|freguesia|administration|government|gobierno"
    ):
        errores.append("adscripción administrativa sin confirmación institucional")
    if hay(r"\bcarers?\b", q) and (hay("acompañante", es) or not hay("cuidador", es)):
        errores.append("el acompañante no equivale al cuidador")
    if (
        hay(
            r"\b(?:territory|region|area|territorio|región|zona)\b.{0,220}\b(?:passed|transferred|ceded|pasó|transferid\w*|cedid\w*)\b",
            q,
        )
        and hay(r"passed to|pasó a|transferred to|cedid[oa] a")
        and (
            not hay(r"territorio|región|zona", es)
            or not hay(r"territory|region|area", en)
        )
    ):
        errores.append("cambio de sujeto entre territorio y edificio")
    for s in (en, es):
        m = re.search(
            r"(?:entre|between|from|desde)\s+(\d{3,4})\s+(?:y|and|to|hasta)\s+(\d{3,4}).{0,180}?\b(?:after|tras|después de|following)\b[^0-9]{0,120}(\d{3,4})",
            s,
        )
        if m and int(m[1]) < int(m[3]):
            errores.append("la intervención empieza antes de su supuesto antecedente")
            break
    if (
        hay(r"monaster|convent|abadía|abbey")
        and hay(r"fundad|founded|se fundó|established")
        and hay(r"siglo (?:i{1,3}|iv|v|[1-5])\b|\b[1-5](?:st|nd|rd|th) century")
    ):
        errores.append("fundación religiosa temprana pendiente de corroboración")
    if (
        hay(r"(?:pope|papa|pontífice|pío|pius)\b")
        and hay(r"petición|request|encargo|commissioned")
        and hay(r"\b\d{3,4}\b")
    ):
        errores.append("cronología del encargo pontificio sin corroborar")
    if (
        hay(r"discrep|contradic|no coinciden|difieren|conflict", dudas)
        and hay(
            r"nombre original|forma original|denominación|original name|original spelling",
            dudas,
        )
        and hay(
            r"original(?:ly)? (?:known|called|name)|conocía originalmente|nombre original|originalmente se"
        )
    ):
        errores.append("denominación original discutida")
    if (
        all(c.lstrip().startswith("|") for c in par.get("citas", []))
        and bool(q)
        and not any(
            par.get("url") == url and all(c in cita for c in par["citas"])
            for url, cita in tablas
        )
        or hay(
            r"\b(?:orden de (?:las )?pestañas|tab order|orden de (?:las )?tablas|no asocia explícitamente|no identifica (?:una |la )?tarifa|without explicit association)\b",
            dudas,
        )
    ) and hay(r"[€£$]|\btarifas?\b|ticket price|admission fee"):
        errores.append("tabla sin asociación explícita a la sede")
    if hay(r"\b(?:museen|museums|museos|sedes|houses)\b", q) and hay(
        r"no (?:se exige|es necesaria|requiere) reserva|no (?:advance )?(?:booking|reservation)|without (?:prior |advance )?(?:booking|reservation)"
    ):
        errores.append("reserva de la red sin alcance local demostrado")
    if (
        hay(r"demolición|demolition", dudas)
        and hay(r"aforo|capacidad|capacity|seats|spectators|espectadores")
        and not hay(r"en (?:19|20)\d{2}|in (?:19|20)\d{2}")
    ):
        errores.append("aforo actual en duda")
    if (
        operadores
        and hay(r"itinerar|visita|tour|opening hours|visit")
        and dominio(par.get("url", "")) not in operadores
        and par.get("url")
    ):
        errores.append("visita de otra fuente frente a consulta previa del operador")
    return errores


def ampliar_tabla(url, cita, paginas):
    # Continuación contigua de la misma tabla. Nunca saltar una segunda cabecera.
    for p in paginas.values():
        if p.get("url") != url:
            continue
        filas = [s.strip() for s in p["lineas"].values() if s.strip()]
        bloque = [s.strip() for s in cita.split("\n") if s.strip()]
        for i, s in enumerate(filas):
            if s != bloque[0] or filas[i : i + len(bloque)] != bloque:
                continue
            extra = []
            for fila in filas[i + len(bloque) :]:
                if not fila.startswith("|") or "---" in fila:
                    break
                extra.append(fila)
            return cita + "\n" + "\n".join(extra)
    return cita


def huellas(x):
    return [firma(lang, norma(x[lang])) for lang in ("es", "en") if x.get(lang)]


def filtrar(resultado, paginas=None):
    pares = resultado["incluidos"]
    operadores = {
        dominio(x["url"])
        for x in pares.values()
        if x.get("url")
        and re.search(
            r"informarse previamente|check in advance|enquire in advance|consultar previamente",
            x["es"] + " " + x["en"],
            re.IGNORECASE,
        )
    }
    tablas = [
        (x["url"], ampliar_tabla(x["url"], c, paginas or {}))
        for x in pares.values()
        if x.get("url")
        for c in x.get("citas", [])
        if not c.lstrip().startswith("|")
        and "|" in c
        and re.search(r"tarif|prices|fees|precios|preise", c, re.IGNORECASE)
    ]
    bajas = dict(resultado["descartes"])
    vetos = set(resultado.get("vetos", []))
    quedan = {}
    for k, x in pares.items():
        motivos = revisar_par(
            x,
            resultado.get("pendiente", ""),
            operadores,
            tablas,
            nombre=resultado.get("nombre", ""),
            paginas=paginas,
            hoy=resultado.get("dia_revision", ""),
        )
        if k in bajas or vetos.intersection(huellas(x)):
            motivos.append("descarte previo pendiente de nueva evidencia")
        if motivos:
            bajas[k] = motivos
        else:
            quedan[k] = x
    if any(
        re.search(
            r"cerrad|cierre|closed|closure", x["es"] + " " + x["en"], re.IGNORECASE
        )
        for k, x in pares.items()
        if k not in quedan
    ):
        for k, x in list(quedan.items()):
            if re.search(
                r"horario|abre |abierto|open(?:s|ing)? |last entry|última entrada",
                x["en"] + " " + x["es"],
                re.IGNORECASE,
            ):
                bajas[k] = ["revisar horario tras retirar excepción"]
                del quedan[k]
    for k in pares.keys() - quedan.keys():
        vetos.update(huellas(pares[k]))
    return resultado | {"incluidos": quedan, "descartes": bajas, "vetos": sorted(vetos)}
