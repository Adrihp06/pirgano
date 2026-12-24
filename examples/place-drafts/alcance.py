"""La exclusión pertenece al objeto solicitado, no a una versión del borrador."""

import hashlib
import json
import re
from pathlib import Path

from sujeto import contradiccion, evidencia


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


def prueba(tipo, nombre, v, textos, *, lugar=None, identidad=None, registro=None):
    if not tipo or v.get("categoria") != tipo or v.get("alcance") != "mismo objeto":
        return "tipo o alcance sin comprobar"
    l = lugar or {"name": nombre, "type": tipo}
    i = identidad or {}
    if incompatible(tipo, i):
        return incompatible(tipo, i)
    if l.get("type") != tipo or l.get("name") != nombre:
        return "entrada incongruente"
    if motivo := contradiccion(l, i, textos):
        return motivo
    cita = v.get("cita", "").strip()
    if not cita or "\n" in cita:
        return "se requiere una descripción de cuerpo en una línea"
    for indice, texto in enumerate(textos):
        for num, linea in enumerate(texto.split("\n"), 1):
            if cita not in linea:
                continue
            dato = evidencia(l, i, texto, linea)
            if dato and (linea.strip() == cita or evidencia(l, i, texto, cita)):
                if registro is not None:
                    registro.update(dato, indice=indice, linea=num)
                return ""
    return "sin sujeto y clase en la descripción literal"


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
    if tipo == "nature.trail" and re.match(
        r"^(?:laguna|lago|lake|lagoon)\b", descripcion
    ):
        return "masa de agua frente a sendero"
    if (
        tipo == "attraction.castle"
        and re.match(r"^(?:palace|palacio|palazzo|palais) (?:and|y|et|e) ", descripcion)
        and not re.search(r"castle|castillo|chateau", descripcion)
    ):
        return "palacio sin prueba de castillo"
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


ABSTENCION = (
    "Sin prueba descriptiva suficiente de sujeto y clase en el cuerpo aceptado."
)


def abstencion(base):
    """Una abstención mecánica no reemplaza ni borra un veto anterior."""
    if bloqueo(base) or not base.get("incluidos"):
        return base
    out = base | {
        "incluidos": {},
        "duda": ABSTENCION,
        "estado": "dudoso",
        "descartes": base["descartes"]
        | {k: ["identidad sin acreditar en alta nueva"] for k in base["incluidos"]},
    }
    return out | {"vinculo": vinculo(out)}


def reanudar(base, previo, lugar, identidad, textos, dictamen):
    """Requiere el original congelado, coincidencia íntegra y nueva prueba literal."""
    if bloqueo(base) or not base.get("incluidos"):
        return base
    sin_soporte = {k: v for k, v in previo.items() if k != "soporte_nuevo"}
    if sin_soporte != base and previo != abstencion(base):
        return (
            previo
            if retencion(previo) and not previo.get("incluidos")
            else abstencion(base)
        )
    if (
        lugar.get("id") != base["id"]
        or (identidad.get("wikidata") or identidad.get("osm")) != base["identidad"]
        or retencion(lugar)
    ):
        return abstencion(base)
    soporte = {}
    if prueba(
        base["tipo"],
        base["nombre"],
        dictamen,
        textos,
        lugar=lugar,
        identidad=identidad,
        registro=soporte,
    ):
        return abstencion(base)
    return base | {
        "soporte_nuevo": soporte | {"cita": dictamen["cita"], "huella": firma(textos)}
    }
