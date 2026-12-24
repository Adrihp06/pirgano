"""Prueba de sujeto en una descripción, independiente del título y de la distancia."""

import re
import unicodedata
from urllib.parse import unquote, urlsplit

CLASE = {
    "attraction.historic_site": r"cascos? antiguos?|historic(?:al)? site|archaeological site|memorial|monument\w*|yacimiento|sitio historico|conjunto historico|ruins|ruinas|necropolis|vestigios|heritage site|standing stone|lighthouse|faro|fortress|fortaleza|castillo|castle|palacio|palace|theatre|teatro|atalaya|watchtower|torre|tower|shrine|santuario|salon|sala|hall|chamber|centro historico|historic(?:al)? centre|stone|incan site",
    "nature.trail": r"trail|footpath|sendero|sentiero|ruta|sentier|caminho",
    "attraction.castle": r"castillo|castle|castello|castelo|chateau|schloss|burg|fortress|fortaleza|castell",
    "nature.park_garden": r"parques?|parks?|gardens?|jardin(?:es|s)?|jardim|giardin[oi]|parcs?",
    "nature.water": r"lakes?|river|rio|loch|lago|laguna|waterfall|cascade|lagoon|see|lagos",
    "nature.mountain": r"mountain|mount|peak|summit|montana|monte|cerro|pico|berg|sierra|cordillera|ridge",
    "nature.area": r"caves?|grotte|grotto|cuevas?|area|island|isla|valley|valle|park|parque|reserve|reserva|parco",
    "nature.beach": r"beach|playa|praia|plage|strand|spiaggia",
    "culture.worship": r"lugar de culto|church|cathedral|iglesia|catedral|basilica|synagogue|sinagoga|mosque|mezquita|temple|templo|monastery|monasterio|mosteiro|convent|abbey|abadia|convento|capilla|shrine|santuario|chiesa|kerk|kapelle|chapel|ermita|sanctuary",
    "attraction.museum": r"museo|museu|museum|gallery|galeria|galleria|musee",
    "entertainment.venue": r"stadium|stadion|estadio|stade|theatre|theater|teatro|arena",
    "attraction.family": r"zoo|zoologico|aquarium|acuario|amusement park|theme park|parque tematico",
}
PARTES = r"car park|parking|visitor centre|ticket office|shop|restaurant|cafeteria|aparcamiento|taquilla|tienda|restaurante|bus stop|station|entrance|hotel|cafe|fundacion|foundation|museum shop|gift shop|funicular"
VERBO = r"is|are|was|were|stands|lies|occupies|contains|dates|sits|forms|es|son|se encuentran?|se situan?|estan?|conforman|fue|eran?|alberga|ocupa|constituye|comunica|recibio|est|sont|si trova|liegt|ist|wurde|fica"


def normal(s):
    s = unicodedata.normalize("NFKD", s.casefold())
    return re.sub(
        r"[\W_]+", " ", "".join(c for c in s if not unicodedata.combining(c))
    ).strip()


def frases(datos):
    if isinstance(datos, str):
        yield datos
    elif isinstance(datos, dict):
        for v in datos.values():
            yield from frases(v)
    elif isinstance(datos, (list, tuple)):
        for v in datos:
            yield from frases(v)


def contiene(t, n):
    return bool(n) and f" {n} " in f" {t} "


def nombres(l, i, t):
    principal = normal(l["name"])
    yield principal, "catálogo"
    if not (i.get("wikidata") or i.get("osm")):
        return
    alias = {normal(a) for a in frases(l.get("aliases", {}))}
    etiqueta = normal(i.get("label") or "")
    if (
        etiqueta == principal
        or etiqueta in alias
        or any(l.get(k) and l[k] == i.get(k) for k in ("osm", "wikidata"))
    ):
        yield etiqueta, "etiqueta de entidad"
    ligado = (
        etiqueta == principal
        or etiqueta in alias
        or (etiqueta and re.sub(r"\bs ", "", principal) == etiqueta)
        or any(
            normal(unquote(urlsplit(u).path.removeprefix("/wiki/"))) == principal
            for u in frases(i.get("wikipedia", {}))
            if (urlsplit(u).hostname or "").endswith(".wikipedia.org")
        )
        or any(i.get(k) and i[k] == l.get(k) for k in ("osm", "wikidata"))
    )
    if not ligado:
        return
    for url in frases(i.get("wikipedia", {})):
        u = urlsplit(url)
        if (u.hostname or "").endswith(".wikipedia.org") and u.path.startswith(
            "/wiki/"
        ):
            titulo, _, sede = unquote(u.path[6:]).replace("_", " ").partition(" (")
            if sede and not contiene(t, normal(sede)):
                continue
            yield normal(titulo), "artículo enlazado por la entidad"


def evaluar(l, i, linea):
    tipo = l["type"]
    if not linea.strip() or re.search(
        r"^\s*(?:[<#>|*\[!]|\d+\.|photo|foto|discover|descubre|copyright)|\b(?:ph|foto|photo|caption|credit|isbn|bibliography|bibliografia)\b|https?://|\|",
        linea,
        re.IGNORECASE,
    ):
        return None
    # No permitir que el recorte de una cita convierta el complemento en sujeto.
    s = re.sub(r"\([^()]*\)|\[[^]]*\]", " ", linea)
    s = re.sub(r"\b([A-Z])\. ", r"\1 ", s)
    s = re.split(r"[.!?](?:\s|$)", s, maxsplit=1)[0]
    t = normal(s)
    m = re.search(r"\b(?:" + VERBO + r")\b", t)
    if not m:
        m = re.search(r"\be\b", t)
    if not m or len(t.split()) < 4:
        return None
    sujeto = t[: m.start()].strip()
    atributo = t[m.end() :].strip()
    if not sujeto or not atributo:
        return None
    if re.search(
        r"\b(?:hall|chamber|salon|sala|chapel|capilla|tower|torre|wing|ala)\b",
        normal(l["name"]),
    ) and not re.search(
        r"\b(?:hall|chamber|salon|sala|chapel|capilla|tower|torre|wing|ala)\b", sujeto
    ):
        return None
    if re.search(
        r"^(?:(?:the|el|la) )?(?:tower|hall|chapel|sala|salon|torre|capilla) (?:of |del |de )",
        sujeto,
    ) and not contiene(
        normal(l["name"]),
        sujeto.split()[1]
        if sujeto.split()[0] in ("the", "el", "la")
        else sujeto.split()[0],
    ):
        return None
    if re.search(r"\b(?:" + PARTES + r")\b", sujeto):
        return None

    if re.search(
        r"\b(?:overlooks|opposite|next to|junto a|frente a|beside|near|cerca de)\b",
        sujeto,
    ):
        return None
    if re.match(
        r"(?:near|next to|junto a|cerca de|opposite|outside|behind|desde|frente a|the entrance to|la entrada de)\b",
        sujeto,
    ):
        return None
    if re.match(
        r"(?:closed|open|available|free|cerrado|abierto|gratis|located near|near |junto a|cerca de)",
        atributo,
    ):
        return None
    clase = CLASE.get(tipo, re.escape(normal(tipo)))
    if not re.search(r"\b(?:" + clase + r")\b", sujeto + " " + atributo[:115]):
        return None
    localidad = normal(l.get("locality") or "")
    if localidad and not contiene(t, localidad):
        return None
    if localidad and re.search(
        r"\b(?:in|en) (?!"
        + re.escape(localidad)
        + r"\b)[a-z]+ (?:near|junto a|cerca de|outside) ",
        atributo,
    ):
        return None
    if localidad and re.search(
        r"\b(?:near|outside|cerca de|junto a) " + re.escape(localidad) + r"\b", atributo
    ):
        return None
    if re.match(
        r"(?:a |an |the |un |una |el |la )?(?:lake|lagoon|river|lago|laguna|rio|canal|hill|mountain|cerro|palace|palacio)\b",
        atributo,
    ) and tipo in {"nature.trail", "attraction.castle", "nature.park_garden"}:
        return None
    if re.match(
        r"(?:an? |the |un |una |el |la )?(?:town|village|municipality|city|ciudad|pueblo|municipio|aldea)\b",
        atributo,
    ):
        return None
    candidatos = list(nombres(l, i, t))
    domain = (urlsplit(l.get("website") or "").hostname or "").split(".")
    host = normal(domain[-2]) if len(domain) > 1 else ""
    for alias in frases(l.get("aliases", {})):
        a = normal(alias)
        if (
            (i.get("wikidata") or i.get("osm"))
            and len(a.split()) >= 2
            and sorted(a.split()) == sorted(normal(l["name"]).split())
        ):
            candidatos.append((a, "variante de orden"))
        if (
            i.get("wikidata")
            and len(a.split()) >= 2
            and host == a
            and set(a.split())
            & {
                principal
                for principal in normal(l["name"]).split()
                if len(principal) > 4
            }
        ):
            candidatos.append((a, "alias coincidente con dominio y nombre"))
        if (
            localidad
            and contiene(t, localidad)
            and len(a.split()) >= 2
            and contiene(normal(l["name"]), a)
        ):
            candidatos.append((a, "alias y localidad"))
    for n, via in list(candidatos):
        if not n:
            continue
        if contiene(sujeto, n):
            continue
        if via == "artículo enlazado por la entidad" and re.match(
            r"^(?:iglesia|chiesa) de san ", n
        ):
            candidatos.append(
                (n.replace(" de san ", " de sant "), "variante de artículo")
            )
        if re.search(
            r"\b(?:popularly known as|tambien llamada|tambien llamado|also known as)\b",
            sujeto,
        ):
            for t2 in [n.rsplit(" ", 1)[0], " ".join(n.split()[1:])]:
                if (
                    len(t2.split()) >= 2
                    and contiene(sujeto, t2)
                    and set(n.split()) <= set(sujeto.split())
                    and re.search(r"\b(?:" + clase + r")\b", sujeto.split(t2)[0])
                ):
                    return {
                        "via": "alias explícito en el sujeto",
                        "nombre": n,
                        "uso": "sin inferir actividad actual",
                    }
    for n, via in candidatos:
        if not contiene(sujeto, n):
            continue
        if re.search(
            r"\b(?:near|next to|junto a|cerca de|overlooks|opposite|outside|behind|desde|frente a)\b",
            sujeto.split(n)[0],
        ):
            continue
        inicio, _, fin = (" " + sujeto + " ").partition(" " + n + " ")
        if re.search(
            r"\b(?:car park|aparcamiento|tienda|shop|ticket office|visitor centre)\b",
            fin,
        ):
            continue
        if re.fullmatch(r"das (?:bereits )?im jahre [0-9]+ erwahnte", inicio.strip()):
            inicio = ""
        if inicio.strip() and not re.fullmatch(
            r"(?:(?:the|el|la|los|las|els|les|il|le|der|die|das|a|o|l|of|de|del|water|megalithic|"
            + clase
            + r")\s+)+",
            inicio.strip() + " ",
        ):
            continue
        if fin.strip() and not re.match(
            r"^(?:also|formerly|tambien|popularmente|known|formally|located|situado|situada|or|o |in |en |de |del |nicknamed|sometimes|called|popularly|"
            + clase
            + r"\b)",
            fin.strip(),
        ):
            continue
        if re.match(
            r"(?:a |an |the |un |una |el |la )?(?:" + PARTES + r")\b", atributo
        ):
            continue
        return {
            "via": via,
            "nombre": n,
            "uso": "sin inferir actividad actual" if tipo == "culture.worship" else "",
        }
    return None


def seccion(l, i, texto, linea):
    """Una parte necesita un encabezado específico y una descripción adyacente de esa parte."""
    if l["type"] != "attraction.historic_site" or not (
        i.get("wikidata") or i.get("osm")
    ):
        return None
    componente = normal(l["name"].split(",")[0])
    if not re.match(r"^(?:salon|sala|hall|chamber) ", componente):
        return None
    if not re.match(
        r"^(?:esta es la sala|esta sala es|this hall is|this chamber is) ",
        normal(linea),
    ):
        return None
    if len(normal(linea).split()) < 8:
        return None
    for m in re.finditer(
        r"^#{1,5} ([^\n]+)\n(?:[ \t]*\n)?([^\n]+)", texto, re.MULTILINE
    ):
        if m[2].strip() != linea.strip() or normal(m[1]) != componente:
            continue
        parent = normal(l["name"].partition(",")[2])
        if (
            not parent
            or not contiene(normal(texto), parent)
            or not contiene(normal(i.get("description") or ""), parent)
        ):
            continue
        return {
            "via": "descripción explícita de sala y conjunto",
            "nombre": componente,
            "uso": "",
        }
    return None


def contexto(l, i, texto, linea):
    """Nombre repartido en dos descripciones del mismo establecimiento."""
    if not (i.get("wikidata") or i.get("osm")) or linea not in texto.split("\n"):
        return None
    nombre = normal(l["name"])
    local = normal(l.get("locality") or "")
    if local and not contiene(normal(linea), local):
        return None
    if l["type"] == "attraction.museum":
        m = re.fullmatch(
            r"(casa museo|casa museu|museo|museu) (?:de |da |do )?(.+)", nombre
        )
        if not m or len(m[2].split()) < 2:
            return None
        if not re.match(
            r"^(?:casa )?(?:museo|museu) (?:destinad[oa]|dedicad[oa]) a ", normal(linea)
        ):
            return None
        seccion = texto.split(linea, 1)[0].split("\n# ")[-1]
        if normal(seccion.split("\n")[0].removeprefix("# ")) not in {
            nombre,
            m[1] + " " + m[2],
        }:
            return None
        if not contiene(normal(linea), m[2]):
            return None
        resto = texto.split(linea, 1)[1].split("\n# ", 1)[0]
        if not re.search(
            r"\b(?:casa|obra|vida|coleccion|colecao) (?:de|da|do) "
            + re.escape(m[2])
            + r"\b",
            normal(resto),
        ):
            return None
        return {"via": "dedicación y contenido del museo", "nombre": nombre, "uso": ""}
    if l["type"] == "culture.worship":
        m = re.fullmatch(r"(.+?) (church|abbey|cathedral|monastery)", nombre)
        if not m or len(m[1].split()) < 2:
            return None
        if (nombre, "artículo enlazado por la entidad") not in nombres(
            l, i, normal(linea)
        ):
            return None
        clase, sede = re.escape(m[2]), re.escape(m[1])
        if not re.match(
            r"^the " + clase + r" of .{2,65} in " + sede + r"\b.+? is ", normal(linea)
        ):
            return None
        if not re.search(
            r"^the (?:[a-z]+ )?" + clase + r" at " + sede + r" (?:was|is) ",
            "\n".join(normal(s) for s in texto.split("\n") if not s.startswith("#")),
            re.MULTILINE,
        ):
            return None
        return {
            "via": "artículo de entidad y dos descripciones de la sede",
            "nombre": nombre,
            "uso": "sin inferir actividad actual",
        }
    return None


def evidencia(l, i, texto, linea):
    if not linea.strip():
        return None
    dato = (
        evaluar(l, i, linea)
        or seccion(l, i, texto, linea)
        or contexto(l, i, texto, linea)
    )
    if (
        dato
        and principal(l, i, texto, linea, dato)
        and clase_independiente(l, i, linea, dato, texto)
        and ubicacion(l, i, texto, linea, dato)
    ):
        return dato


def contradiccion(l, i, textos):
    """Los indicios en contra sobreviven a la elección de otra cita o página."""
    tipo = l["type"]
    if tipo not in CLASE:
        return "categoría sin verificador"
    descripcion = normal(i.get("description") or "")
    cabecera = re.split(r"\b(?:in|en|de|of|at|near)\b", descripcion, maxsplit=1)[
        0
    ].strip()
    if re.fullmatch(
        r"(?:[a-z]+ ){0,3}(?:hotel|shop|restaurant|village|town|municipality|painting|novel|book|company|railway station|bus stop|city|pueblo|municipio|empresa|estacion|libro|novela|cuadro)",
        cabecera,
    ):
        return "entidad de clase ajena"
    for campo in ("wikidata", "osm"):
        if i.get(campo) and l.get(campo) and i[campo] != l[campo]:
            return "identificadores discordantes"
    for texto in textos:
        referido = False
        for frase in re.split(r"(?<=[.!?])\s+|\n", texto):
            t = normal(frase)
            if not t:
                continue
            if re.match(
                r"^(?:this page is about|this article describes|esta pagina trata de) ",
                t,
            ) and not any(contiene(t, n) for n, _ in nombres(l, i, t)):
                return "sujeto principal distinto"
            sujeto = re.split(
                r"\b(?:is|es|was|fue|stands|lies|never|not to be confused|no confundir)\b",
                t,
                maxsplit=1,
            )[0].strip()
            vinculado = any(
                contiene(sujeto, n) for n, _ in nombres(l, i, t)
            ) or sujeto in {
                "it",
                "this",
                "this building",
                "el edificio",
                "este edificio",
                "este lugar",
                "the building",
                "the site",
                "this site",
                "este sitio",
            }
            if (
                not vinculado
                and referido
                and re.match(
                    r"^(?:never built|never completed|demolished|nunca se construyo|fue demolido|fue demolida|no existe|no llego a construirse|in reality|en realidad)",
                    t,
                )
            ):
                vinculado = True
            if not vinculado:
                continue
            if re.search(
                r"\b(?:shop|chapel of|tower of|restaurant|parking|cafeteria|aparcamiento|tienda|torre de|capilla de)\b",
                sujeto,
            ) and not contiene(normal(l["name"]), sujeto):
                continue
            referido = True
            if re.search(
                r"\b(?:fictional|imaginary|fictici[oa]|imaginari[oa]|proposed|planned but|unbuilt|never (?:actually )?(?:built|constructed|existed|completed)|does not exist|only exists|exists only|no longer (?:exists|stands)|no physical|demolished|razed|torn down|destroyed completely|completely destroyed|never materialized|virtual only|virtual museum|digital only|scale model|replica of|reconstruction of|project for|never opened|nunca (?:se construyo|existio)|no llego a construirse|no existe(?! peligro| riesgo| evidencia)|solo existe|ya no existe|demolid[oa]|derribad[oa]|proyecto de|maqueta de|replica de|museo virtual)\b",
                t,
            ) and not re.search(
                r"\b(?:not demolished|never demolished|no fue demolido|no fue demolida|rebuilt|reconstruid[oa])\b",
                t,
            ):
                return "existencia física sin acreditar"
            local = normal(l.get("locality") or "")
            if local and re.search(
                r"\b(?:not in|no (?:esta )?en|outside|fuera de) "
                + re.escape(local)
                + r"\b",
                t,
            ):
                return "localidad contradicha"
            if re.search(
                r"\b(?:not the same (?:as|site)|different (?:building|site) from|no corresponde a|no es el mismo|homonimo de|not to be confused with|no confundir con)\b",
                t,
            ):
                return "riesgo de homonimia o alcance"
            if re.search(
                r"\b(?:is not|isn t|no es|never was|nunca fue) (?:an? |the |un |una |el |la )?(?:"
                + CLASE[tipo]
                + r")\b",
                t,
            ):
                return "negación de la categoría"
            if re.search(
                r"\b(?:is actually|is instead|is in fact|es en realidad|is|es) (?:an? |the |un |una |el |la )?(?:town|hotel|village|fictional|replica|replica de|pueblo|municipio|estacion|restaurant|shop|bus stop)\b",
                t,
            ):
                return "otro objeto en el contexto"
    return ""


def ubicacion(l, i, texto, linea, dato):
    local = normal(l.get("locality") or "")
    if local:
        t = normal(linea)
        t = re.split(r"\b(?:" + VERBO + r"|e)\b", t, maxsplit=1)[-1]
        if re.search(
            r"\b(?:in|en) (?!"
            + re.escape(local)
            + r"\b)(?:[a-z]+ ){1,2}(?:rather than|not in|no en|instead of|y no en) ",
            t,
        ):
            return False
        if not re.search(
            r"\b(?:in|en|at|dans|a|bei|within|inside|nel|em|situado en|situada en) (?:the (?:city|town|village|municipality|district|centre|center) of |(?:el|la) (?:ciudad|municipio|localidad|centro|pueblo|villa) de )?"
            + re.escape(local)
            + r"\b",
            t,
        ):
            return False
        return not re.search(
            r"\b(?:near|outside|from|cerca de|junto a|desde|fuera de) "
            + re.escape(local)
            + r"\b",
            t,
        )
    if dato["via"] in {
        "descripción explícita de sala y conjunto",
        "artículo de entidad y dos descripciones de la sede",
    }:
        return True
    if dato["via"] == "dedicación y contenido del museo":
        return bool(re.search(r"\b\d{4,6} [A-ZÀ-Þ]", texto))
    descripcion = normal(i.get("description") or "")
    t = normal(linea)
    # La clase o el alias aislados no sitúan el objeto.
    atributo = re.split(r"\b(?:" + VERBO + r"|e)\b", t, maxsplit=1)[-1]
    geografia = re.split(
        r"\b(?:in|en|de|of|at|near|located in)\b", descripcion, maxsplit=1
    )
    if len(geografia) == 2 and any(
        len(w) > 3 and contiene(t, w)
        for w in geografia[-1].split()
        if w
        not in {
            "with",
            "from",
            "city",
            "region",
            "country",
            "area",
            "province",
            "town",
            "municipality",
            "located",
        }
    ):
        return True
    if re.search(
        r"\b(?:near|outside|next to|cerca de|junto a)\b", atributo
    ) and not re.search(r"\b(?:in|en|at|within) ", atributo):
        return False
    # Solo topónimos en la descripción, no enlaces, coordenadas ni encabezados.
    return bool(
        re.search(
            r"\b(?:in|en|at|within|inside|em|nel|of|entre|de|da|del|della|sobre|dans|bei|from|above|near|along|im|der) (?:[a-zà-ÿ]+ ){0,6}[A-ZÀ-ÞĀ-Ž][^\W\d_]{2,}",
            linea,
        )
        and re.search(
            r"\b(?:in|en|at|within|inside|em|nel|of|entre|de|da|del|della|sobre|dans|bei|from|above|near|along|im|der) ",
            atributo,
        )
    )


def principal(l, i, texto, linea, dato):
    if dato["via"] in {
        "descripción explícita de sala y conjunto",
        "dedicación y contenido del museo",
    }:
        return True
    # Una descripción incidental en un itinerario no convierte la página en monografía.
    antes = texto.partition(linea)[0]
    if re.search(
        r"(?im)^#{1,6}\s+(?:fictional|imaginary|unbuilt|proposed|virtual|planned|proyectos|ficcion|fiction|novel|film|game|nearby|excursions|itinerary|itinerario|alrededores)\b",
        antes,
    ):
        return False
    if re.search(
        r"\b(?:this page (?:is about|describes)|this article (?:concerns|describes|is about)|el objeto de esta pagina es|esta pagina trata de) ",
        normal(texto),
    ) and any(
        not contiene(normal(s), dato["nombre"])
        for s in texto.split("\n")
        if re.match(
            r"^(?:this page|this article|esta pagina|el objeto de esta pagina) ",
            normal(s),
        )
    ):
        return False
    titulos = [normal(t) for t in antes.split("\n") if t.startswith("# ")]
    if (
        titulos
        and titulos[-1]
        not in {"history", "historia", "overview", "description", "descripcion"}
        and not contiene(titulos[-1], dato["nombre"])
        and not any(contiene(titulos[-1], n) for n, _ in nombres(l, i, normal(linea)))
    ):
        return False
    if re.search(
        r"^#{1,6} (?:nearby|around|see also|other |also visit|related|alrededores|otros |cerca|lugares cercanos|vease tambien|attractions nearby)",
        antes,
        re.IGNORECASE | re.MULTILINE,
    ):
        return False
    if re.search(
        r"\b(?:this (?:article|page|guide) (?:covers|is about|describes)|esta (?:pagina|guia) (?:describe|trata de)|nearby attractions|other attractions|otros lugares|lugares cercanos)\b",
        normal(antes),
    ) and not contiene(normal(antes), dato["nombre"]):
        return False
    for s in antes.split("\n"):
        if not s.strip() or s.startswith(("#", "*", "[", ">", "|")) or "http" in s:
            continue
        if re.match(
            r"^(?:the |el |la )?.{1,72}?\b(?:is|es|was|fue|stands|lies)\b .+", normal(s)
        ) and not contiene(
            re.split(r"\b(?:is|es|was|fue|stands|lies)\b", normal(s), maxsplit=1)[0],
            dato["nombre"],
        ):
            return False
    return True


def clase_independiente(l, i, linea, dato, texto):
    tipo = l["type"]
    if dato["via"] in {
        "descripción explícita de sala y conjunto",
        "dedicación y contenido del museo",
        "artículo de entidad y dos descripciones de la sede",
    }:
        return True
    t = normal(
        re.split(
            r"[.!?](?:\s|$)",
            re.sub(
                r"\b([A-Z])\. ", r"\1 ", re.sub(r"\([^()]*\)|\[[^]]*\]", " ", linea)
            ),
            maxsplit=1,
        )[0]
    )
    m = re.search(r"\b(?:" + VERBO + r"|e)\b", t)
    if not m:
        return False
    atributo = t[m.end() :].strip()
    cabeza = re.split(
        r"\b(?:overlooks|overlooking|looking towards|facing|formerly housing|next door to|adjacent to|across from|opposite|around|behind|below|beneath|beside|enfrente de|al lado de|frente al|cerca del|detras de|junto a la|que contiene|which|whose|where|that houses|that contains|that includes|that serves|that features|in which|home of|site of a|site of the|sede de|sede del|lugar donde|containing|housing|including|featuring|surrounding|leading to|home to|known for|famous for|que|donde|cuyo|cuya|incluye|alberga|contiene|rodeando|conocid[oa] por|junto al|delante de|near|next to|beside|opposite|overlooking|by|with|junto a|cerca de|frente a|con|inside|within|part of|parte de|in the grounds of)\b",
        atributo,
        maxsplit=1,
    )[0]
    if re.match(
        r"(?:an? |the |una? |el |la )?(?:part of|parte de|wing of|section of|annex of|anexo de|hotel|cafe|shop|park entrance|station|village|brand|book|film|festival|company|association|street|bus stop|road|painting|novel|novela|concert hall|event venue|empresa|calle|pelicula|libro|cuadro)\b",
        atributo,
    ):
        return False
    if m[0] in {"contains", "alberga", "ocupa", "occupies"} and not re.search(
        r"\b(?:" + CLASE[tipo] + r")\b", normal(i.get("description") or "")
    ):
        return False
    if re.match(
        r"(?:(?:the|a|an|un|una|el|la) )?(?:[a-z]+ ){0,2}(?:building|complex|site|district|collection|route|edificio|conjunto|complejo|barrio|coleccion|ruta) (?:of|del|de|in|en|for|para|around|surrounding) ",
        cabeza,
    ) and not re.search(
        r"\b(?:" + CLASE[tipo] + r")\b",
        re.split(r"\b(?:of|del|de|in|en|for|para|around) ", cabeza, maxsplit=1)[0],
    ):
        return False
    # Admitir una segunda descripción solo en el mismo bloque expositivo.
    # No buscar confirmación en una lista de otros lugares o en el pie de página.
    bloque = []
    for fragmento in texto.partition(linea)[2].split("\n"):
        if fragmento.lstrip().startswith(("#", "*", "[", ">", "|")) or len(bloque) >= 4:
            break
        if fragmento.strip():
            bloque.append(fragmento)
    apoyo = normal(" ".join([linea, *bloque]))
    if (
        tipo == "attraction.museum"
        and re.match(
            r"(?:a cent(?:er|re) dedicated to|un centro (?:para|de))", atributo
        )
        and re.search(
            r"\b(?:it is (?:one of the )?(?:national |regional |local )?museums?|el museo (?:ofrece|conserva|expone))\b",
            apoyo,
        )
    ):
        return True
    if (
        tipo == "attraction.castle"
        and re.search(
            r"^(?:es un palacio castillo|it is a castle palace)\b",
            normal(" ".join(bloque)),
        )
        and re.search(
            r"castle palace|castillo palacio", normal(i.get("description") or "")
        )
    ):
        return True
    if tipo == "culture.worship" and re.search(
        r"\b"
        + re.escape(dato["nombre"])
        + r" (?:was|is|fue|es) (?:\w+ ){0,6}(?:monastic house|monastic complex|monasterio|abadia)\b",
        apoyo,
    ):
        return True
    if (
        tipo == "nature.park_garden"
        and re.search(r"\b(?:jardines|gardens|jardins)\b", t)
        and re.search(
            r"\b(?:(?:se ampliaron|se crearon|se inauguraron|se plantaron) los jardines|los jardines se ampliaron|the gardens were expanded|els jardins es van ampliar)\b",
            apoyo,
        )
    ):
        return True
    if re.search(
        r"\b(?:about|named after|in honour of|dedicated to a |sobre|en honor de|llamado como)\b",
        cabeza,
    ):
        return False
    if re.search(
        r"\b(?:"
        + CLASE[tipo]
        + r") (?:shop|store|cafe|parking|station|entrance|ticket office|visitor centre|bus stop|restaurant|foundation|project|association|model|replica)\b",
        cabeza,
    ):
        return False
    # El complemento geográfico o de pertenencia no clasifica al sujeto.
    if re.search(r"\b(?:" + CLASE[tipo] + r")\b", cabeza[:115]):
        predicado = re.split(
            r"\b(?:in|en|at|para|for|from|inside|de un|de una|of a|of an|of the|del|de la)\b",
            cabeza,
            maxsplit=1,
        )[0]
        return bool(
            re.search(r"\b(?:" + CLASE[tipo] + r")\b", predicado)
            or re.match(
                r"(?:one of |uno de |una de |the common name for |un lugar de culto)",
                cabeza,
            )
        )
    # Una localización solo complementa una clase corroborada fuera del nombre.
    descripcion = normal(i.get("description") or "")
    return bool(
        (i.get("wikidata") or i.get("osm"))
        and re.search(r"\b(?:" + CLASE[tipo] + r")\b", descripcion)
        and re.match(
            r"(?:located|situad[oa]|ubicad[oa]|built|fundad[oa]|en |in |malerisch|racchiuso|on |el nombre de)",
            atributo,
        )
    )
