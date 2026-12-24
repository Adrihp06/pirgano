"""Revisión de capturas locales. Uso: revisar_pares.py entradas.jsonl DIA carpeta_nueva

Cada línea conserva id, identidad, estado, motivo, alcance y vinculo del exportador, nombre, tipo, items (clave S/P -> [es,en,citas]) y paginas
(clave -> url, fecha ISO, actual, lineas). Marcar actual solo con identidad,
autoridad y fecha comprobadas. Las claves de línea son pagina:numero.
"""

import json
import sys
from datetime import date
from pathlib import Path

from alcance import bloqueo, proteger
from condiciones import afecta, detectar, pendientes
from contraste import aplicar, cerrar
from dictamen import ACTIVIDAD, actividad, defecto
from entrada import leer_jsonl
from reproducir import elegir
from texto import del_lote


def validar(v, entrada):
    if (
        not isinstance(v["quitar"], dict)
        or not set(v["quitar"]) <= entrada["items"].keys()
        or not isinstance(v["agregar"], list)
        or not isinstance(v["duda"], str)
        or not isinstance(v["pendiente"], str)
    ):
        return "esquema"
    for x in v["agregar"]:
        if (
            not all(isinstance(x[s], str) and x[s].strip() for s in ("es", "en"))
            or not isinstance(x["pruebas"], list)
            or not x["pruebas"]
            or not all(isinstance(k, str) for k in x["pruebas"])
            or x["bloque"] not in ["resumen", "por_que_ir", "aviso"]
        ):
            return "elemento inválido"
    return ""


def revisar(a, hoy, pedir, carpeta):
    if bloqueo(a):
        return proteger(a, {})

    def llamar(nombre, data, nivel, valida, sufijo=""):
        prompt = (
            Path(__file__).parent / "instrucciones" / (nombre + ".txt")
        ).read_text()
        v, e = pedir(
            prompt,
            json.dumps(data, ensure_ascii=False),
            nivel,
            nombre,
            carpeta.name,
            valida,
        )
        if e:
            raise ValueError(e)
        (carpeta / (nombre + sufijo + ".json")).write_text(
            json.dumps(v, ensure_ascii=False)
        )
        return v

    v = llamar(
        "contraste",
        a | {"condiciones": detectar(a["paginas"])},
        "high",
        lambda v: validar(v, a),
    )
    salida = aplicar(a, v, hoy)
    items = salida["incluidos"]
    if not items:
        return salida

    def verificar(v):
        return (
            ""
            if isinstance(v, dict)
            and set(v) == set(items)
            and all(
                isinstance(x, dict)
                and set(x) == {"reparo", "uso"}
                and isinstance(x["reparo"], str)
                and not defecto(x["uso"], ACTIVIDAD)
                for x in v.values()
            )
            else "control incompleto"
        )

    datos = {
        "nombre": a["nombre"],
        "tipo": a["tipo"],
        "incluidos": items,
        "pendiente": salida["pendiente"],
        "paginas": a["paginas"],
        "condiciones": detectar(a["paginas"]),
    }
    control = llamar("contraste-final", datos, "low", verificar)
    for k, x in items.items():
        x["uso"] = control[k]["uso"]
    final = proteger(
        a,
        cerrar(
            salida,
            {
                k: x["reparo"] or actividad(x["uso"], a["paginas"], hoy)
                for k, x in control.items()
            },
            a["paginas"],
        ),
    )

    if not final.get("incluidos") or bloqueo(final):
        return final
    opciones = proponer(a, final, items, hoy, llamar)
    for h in pendientes(a["paginas"], final["incluidos"]):
        final = elegir(final, a["paginas"], hoy, h, opciones)
    return final


def proponer(a, final, items, hoy, llamar):
    opciones = []
    for j, h in enumerate(pendientes(a["paginas"], final["incluidos"])):
        clase = h["clase"]
        pg = a["paginas"][h["pagina"]]
        if (
            clase not in {"movilidad", "justificante"}
            or not pg.get("actual")
            or not del_lote(pg.get("fecha"), hoy)
        ):
            continue
        par = None
        if clase == "justificante":
            afectados = [
                x
                for x in items.values()
                if x.get("url") == pg["url"] and afecta(h, x, pg)
            ]
            if len(afectados) != 1:
                continue
            par = afectados[0]
        msg = {
            "nombre": a["nombre"],
            "clase": clase,
            "alerta": h["linea"],
            "pagina": pg,
            "par": par,
        }

        def valida_uno(x, pg=pg):
            if (
                not isinstance(x, dict)
                or set(x) != {"es", "en", "pruebas"}
                or not isinstance(x["pruebas"], list)
                or not all(
                    isinstance(k, str) and k in pg["lineas"] for k in x["pruebas"]
                )
                or not all(isinstance(x[k], str) for k in ("es", "en"))
            ):
                return "esquema"
            return ""

        def valida(valor, uno=valida_uno):
            candidatos = valor if isinstance(valor, list) else [valor]
            return (
                ""
                if 1 <= len(candidatos) <= 3 and not any(uno(c) for c in candidatos)
                else "esquema"
            )

        respuesta = llamar("completar", msg, "low", valida, f"-{j}")
        for pos, v in enumerate(
            respuesta if isinstance(respuesta, list) else [respuesta]
        ):
            if not v["pruebas"]:
                continue
            aviso = {
                "clase": clase,
                "es": v["es"],
                "en": v["en"],
                "lineas": v["pruebas"],
            }
            control = llamar(
                "validar-condiciones",
                msg | {"avisos": [aviso]},
                "low",
                lambda v, clase=clase: (
                    "" if isinstance(v, dict) and set(v) == {clase} else "clase"
                ),
                f"-{j}-{pos}",
            )
            opciones.append({"propuesta": v, "control": control})
    return opciones


if __name__ == "__main__":
    from modelo import pide_json

    ruta, dia, dest = sys.argv[1:]
    fecha = date.fromisoformat(dia).isoformat()
    base = Path(dest)
    base.mkdir(mode=0o700)
    with (base / "salida.jsonl").open("x") as f:
        for i, a in enumerate(leer_jsonl(ruta), 1):
            d = base / str(i)
            d.mkdir()
            out = (
                revisar(a, fecha, pide_json, d)
                if a["paginas"]
                else proteger(a, {"duda": "sin fuentes", "incluidos": {}})
            )
            print(json.dumps(out, ensure_ascii=False), file=f, flush=True)
