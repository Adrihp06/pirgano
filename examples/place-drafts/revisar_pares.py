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
from condiciones import detectar
from contraste import aplicar, cerrar
from entrada import leer_jsonl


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

    def llamar(nombre, data, nivel, valida):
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
        (carpeta / (nombre + ".json")).write_text(json.dumps(v, ensure_ascii=False))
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
            and all(isinstance(x, str) for x in v.values())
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
    return proteger(
        a,
        cerrar(
            salida, llamar("contraste-final", datos, "low", verificar), a["paginas"]
        ),
    )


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
