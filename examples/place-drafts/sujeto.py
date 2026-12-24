"""Prueba de sujeto en una descripción, independiente del título y de la distancia."""

import re
import unicodedata
from urllib.parse import unquote, urlsplit

CLASE = {
    "attraction.historic_site": r"historic(?:al)? site|archaeological site|memorial|monument\w*|yacimiento|sitio historico|conjunto historico|ruins|ruinas|necropolis|vestigios|heritage site|standing stone|lighthouse|faro|fortress|fortaleza|castillo|castle|palacio|palace|theatre|teatro|atalaya|watchtower|torre|tower|shrine|santuario|salon|sala|hall|chamber|centro historico|historic(?:al)? centre|stone|incan site",
    "nature.trail": r"trail|footpath|sendero|sentiero|ruta|sentier|caminho",
    "attraction.castle": r"castillo|castle|castello|castelo|chateau|schloss|burg|fortress|fortaleza|castell",
    "nature.park_garden": r"parques?|parks?|gardens?|jardin(?:es|s)?|jardim|giardin[oi]|parcs?",
    "nature.water": r"lakes?|river|rio|loch|lago|laguna|waterfall|cascade|lagoon|see|lagos",
    "nature.mountain": r"mountain|mount|peak|summit|montana|monte|cerro|pico|berg|sierra|cordillera|ridge",
    "nature.area": r"caves?|grotte|grotto|cuevas?|area|island|isla|valley|valle|park|parque|reserve|reserva|parco",
    "nature.beach": r"beach|playa|praia|plage|strand|spiaggia",
    "culture.worship": r"church|cathedral|iglesia|catedral|basilica|synagogue|sinagoga|mosque|mezquita|temple|templo|monastery|monasterio|mosteiro|convent|abbey|shrine|santuario|chiesa|kerk|kapelle|chapel|ermita|sanctuary",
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
    if i.get("label"):
        yield normal(i["label"]), "etiqueta de entidad"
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
    if not m or len(t.split()) < 5:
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
    return (
        evaluar(l, i, linea)
        or seccion(l, i, texto, linea)
        or contexto(l, i, texto, linea)
    )
