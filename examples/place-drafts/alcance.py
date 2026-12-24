"""La exclusión pertenece al objeto solicitado, no a una versión del borrador."""

import hashlib
import json
import re
from pathlib import Path


def firma(*datos):
    return hashlib.sha256(
        json.dumps(datos, sort_keys=True, ensure_ascii=False).encode()
    ).hexdigest()


def huella(lugar, fuente, duda):
    return firma(
        "alcance-v1",
        lugar,
        fuente.get("status"),
        fuente.get("identity"),
        duda,
        [
            [(p.get("url"), p.get("content")) for p in fuente.get(k) or []]
            for k in ("pages", "unproven_pages")
        ],
    )


def retencion(r):
    if (
        r.get("estado") == "dudoso"
        or r.get("duda")
        or r.get("identidad_dudosa")
        or (r.get("exclusiones") or {}).get("identidad")
    ):
        return r.get("motivo") or r.get("duda") or "identidad excluida"
    return ""


def anteriores(ruta):
    if not Path(ruta).exists():
        return {}
    with Path(ruta).open() as f:
        rows = [json.loads(line) for line in f]
    if len({r["id"] for r in rows}) != len(rows):
        raise ValueError("identificadores repetidos")
    return {r["id"]: r for r in rows}


def vinculo(a):
    return firma(
        a.get("id"),
        a.get("tipo"),
        a.get("identidad"),
        a.get("alcance", ""),
        a.get("nombre"),
        a.get("estado"),
    )


def bloqueo(a):
    if motivo := retencion(a):
        return motivo
    if a.get("estado") not in {"con borrador", "solo datos"}:
        return "sin aprobación previa del objeto"
    if not all(a.get(k) for k in ("id", "tipo", "identidad")):
        return "falta objeto o tipo"
    if a.get("vinculo") != vinculo(a):
        return "cambió el objeto, tipo o alcance"
    return ""


def vincular(r):
    return {
        k: r[k]
        for k in (
            "id",
            "identidad",
            "nombre",
            "tipo",
            "estado",
            "motivo",
            "vinculo",
            "alcance",
            "duda",
            "identidad_dudosa",
            "exclusiones",
            "vetos",
        )
        if k in r
    }


def prueba(tipo, nombre, v, textos, alias=()):
    q = v.get("cita", "").strip()
    if not tipo or v.get("categoria") != tipo or v.get("alcance") != "mismo objeto":
        return "tipo o alcance sin comprobar"
    if (
        not q
        or q.casefold() == nombre.strip().casefold()
        or not any(q in t for t in textos)
    ):
        return "sin descripción literal del objeto"
    if re.search(
        r"\b(?:near|nearby|next to|close to|cerca de|junto a|próxim[oa] a|a pocos metros de)\b",
        q,
        re.IGNORECASE,
    ):
        return "relación de proximidad pendiente de verificar"
    nombres = [nombre, *(alias or ())]
    if not any(
        isinstance(n, str) and n.strip() and n.strip().casefold() in q.casefold()
        for n in nombres
    ):
        return "la cita no identifica al sujeto"
    if len(re.findall(r"[^\W\d_]+", q)) < 4:
        return "descripción insuficiente"
    # Evitar que una descripción del entorno avale un elemento concreto.
    clases = {
        "attraction.historic_site": r"historic(?:al)? site|archaeological site|memorial|monument\w*|yacimiento|sitio histórico|conjunto histórico|ruins|ruinas|necrópolis|necropolis|vestigios|heritage site|standing stone|lighthouse|faro|fortress|fortaleza|castillo|castle|palacio|palace|theatre|teatro|atalaya|watchtower|torre|tower|shrine|santuario",
        "nature.trail": r"trail|footpath|sendero|sentiero|ruta|sentier|caminho",
        "attraction.castle": r"castillo|castle|castello|castelo|château|schloss|burg|fortress|fortaleza",
        "nature.park_garden": r"parque|park|garden|jardín|jardim|giardino|parco|parc",
    }
    if tipo in clases and not re.search(
        r"\b(?:" + clases[tipo] + r")\b", q, re.IGNORECASE
    ):
        return "la cita no acredita la clase pedida"
    return ""


def proteger(entrada, salida):
    motivo = bloqueo(entrada) or retencion(salida)
    if not motivo and any(
        k in salida and salida[k] != entrada.get(k)
        for k in ("id", "tipo", "identidad", "nombre", "vinculo", "alcance", "estado")
    ):
        motivo = "resultado de otro objeto o alcance"
    if motivo:
        bajas = dict(salida.get("descartes", {}))
        for k in sorted(
            set(entrada.get("items", {})) | set(salida.get("incluidos", {}))
        ):
            bajas[k] = [motivo]
        vacio = entrada.get("estado") == "sin información" and not retencion(entrada)
        salida = {
            "incluidos": {},
            "descartes": bajas,
            "duda": "" if vacio else motivo,
            "pendiente": entrada.get("motivo", "") if vacio else "",
            "estado": "sin información" if vacio else "dudoso",
        }
    if not motivo:
        salida = salida | {"estado": entrada["estado"]}
    return salida | {
        k: entrada[k]
        for k in ("id", "tipo", "identidad", "alcance", "vinculo", "nombre")
        if k in entrada
    }


def firma_auditoria(r, base):
    textos = [
        (base / "paginas" / r["id"] / f"{p['n']}.md").read_text()
        for p in r["paginas"]
        if p["filtro"]["respuesta"] == "es del lugar"
    ]
    return firma(r, textos)


def comprobar_contexto(item, r, a, previo):
    if retencion(previo):
        return retencion(previo)
    if retencion(a) or retencion(item):
        return retencion(a) or retencion(item)
    if item != r["lugar"] or item.get("type") != a.get("tipo") or not item.get("type"):
        return "el catálogo no coincide con la captura"
    identidad = r.get("identidad") or {}
    if conflicto := incompatible(item["type"], identidad):
        return conflicto
    codigo = identidad.get("wikidata") or identidad.get("osm")
    if codigo != a.get("identidad"):
        return "la identidad de la captura no coincide con el registro"
    if previo and any(
        previo.get(k) != a.get(k) for k in ("tipo", "identidad", "alcance", "nombre")
    ):
        return "cambio de tipo, identidad o alcance"
    return ""


def incompatible(tipo, identidad):
    """Solo contradicciones explícitas en la clase del sujeto. Nunca acredita por sí sola."""
    descripcion = ((identidad or {}).get("description") or "").strip().casefold()
    sujeto = re.split(
        r"\s+(?:in|of|en|on|located|situado|situada|near|de)\s+",
        descripcion,
        maxsplit=1,
    )[0]
    natural = r"lake|lagoon|river|island|peninsula|mountain|hill|canal|valley|lago|laguna|río|isla|península|montaña|cerro|valle"
    if tipo == "attraction.historic_site":
        patron = natural + r"|accident|disaster|battle|event|accidente|desastre|batalla"
    elif tipo in {"nature.trail", "nature.park_garden"}:
        patron = natural
    elif tipo == "attraction.castle":
        patron = r"palace|palacio|palazzo|palais"
    else:
        return ""
    if re.fullmatch(rf"(?:[\w]+\s+)*(?:{patron})", sujeto) and not re.search(
        r"\b(?:trail|park|garden|site|monument|castle|castillo|parque|sendero|yacimiento)\b",
        sujeto,
    ):
        return "clase incompatible con el objeto pedido: " + sujeto
    return ""


def pendiente(base, clave):
    """También cubrir interrupciones entre la captura, la auditoría y la exportación."""
    ruta = base / "lugares" / (clave + ".json")
    if ruta.exists():
        r = json.loads(ruta.read_text())
        if r.get("estado_pirgano") == "ambiguous" or r.get("identidad_dudosa"):
            return retencion(r) or "identidad ambigua"
    ruta = base / "auditoria" / (clave + ".json")
    if ruta.exists():
        v = json.loads(ruta.read_text()).get("resultado", {}).get("identidad", {})
        if v.get("objeto") or v.get("tipo"):
            return v.get("objeto") or v["tipo"]
    return ""
