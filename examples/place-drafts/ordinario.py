"""Transforma la auditoría ordinaria al contrato compartido de identidad y salida.
ordinario.py CARPETA DIA"""

import json
import os
import sys
from pathlib import Path

from alcance import firma, vincular
from dictamen import contexto_fuentes
from entrada import leer_jsonl
from reproducir import Pendiente, codificar, ejecutar, escribir
from revisar_pares import proponer


def preparar(d, hoy):
    lugares = {l["id"]: l for l in leer_jsonl(d / "lugares.jsonl")}
    for x in leer_jsonl(d / "borradores.jsonl"):
        ident = x["id"]
        ruta = d / "lugares" / (ident + ".json")
        r = (
            json.loads(ruta.read_text())
            if ruta.exists() and x["frases"] + x["practicos"]
            else {}
        )
        pags = [
            (
                p,
                (d / "paginas" / ident / f"{p['n']}.md")
                .read_text()
                .split("\n---\n", 1)[1],
            )
            for p in r.get("paginas", [])
            if p["filtro"]["respuesta"] == "es del lugar"
        ]
        identidad = r.get("identidad") or {}
        pares = {}
        for j, s in enumerate(x["frases"], 1):
            pares[f"S{j}"] = {
                "es": s["es"],
                "en": s["frase"],
                "bloque": s["bloque"],
                "citas": [x["hechos"][k]["cita"] for k in s["hechos"]],
                "uso": s["uso"],
            }
        for j, p in enumerate(x["practicos"], 1):
            pares[f"P{j}"] = {
                "es": p["aviso_es"],
                "en": p["aviso_en"],
                "bloque": "aviso",
                "url": p["url"],
                "fecha": p["consultado"],
                "citas": [p["cita"]] + [q["cita"] for q in p.get("condiciones", [])],
                "uso": p["uso"],
            }
        base = vincular(x) | {
            "incluidos": pares,
            "descartes": {},
            "buscado": x["buscado"],
            "fuentes_miradas": x["fuentes_miradas"],
            "reintentar": bool(x.get("reintentar")),
        }
        yield {
            "base": base,
            "previo": base,
            "lugar": lugares[ident],
            "identidad": identidad,
            "textos": [t for _, t in pags],
            "titulos": [p["titulo"] or "" for p, _ in pags],
            "urls": [p["url"] for p, _ in pags],
            "dictamen": x["prueba_identidad"],
            "paginas": contexto_fuentes(lugares[ident], pags, hoy, identidad),
            "opciones": [],
        }


def main(d, hoy):
    os.environ["FICHAS_REGISTRO"] = str(d / "complementos.jsonl")
    from modelo import SinRespuesta, pide_json

    cache = d / "respuestas"
    cache.mkdir(exist_ok=True)

    def generar(y, f, hoy):
        def llamar(nombre, data, nivel, valida, sufijo):
            prompt = (
                Path(__file__).parent / "instrucciones" / (nombre + ".txt")
            ).read_text()
            key = firma(os.environ["FICHAS_MODELO"], y["id"], hoy, prompt, data, nivel)
            ruta = cache / (key + ".json")
            if ruta.exists():
                v = json.loads(ruta.read_text())
                if not valida(v):
                    return v
            try:
                v, error = pide_json(
                    prompt,
                    json.dumps(data, ensure_ascii=False),
                    nivel,
                    nombre,
                    y["id"],
                    valida,
                )
            except SinRespuesta as e:
                raise Pendiente(str(e)) from e
            if error:
                raise Pendiente(f"{nombre}: {error}")
            escribir(ruta, codificar(v))
            return v

        return proponer(
            {"nombre": y["nombre"], "paginas": f["paginas"]},
            y,
            y["incluidos"],
            hoy,
            llamar,
        )

    destino = d / "revision"
    salida = ejecutar(preparar(d, hoy), destino, hoy, generar=generar, renovar=True)
    for fase in ("identidad.jsonl", "salida.jsonl"):
        escribir(d / fase, (destino / fase).read_text())
    faltan = [x for x in salida if x.get("complemento_pendiente")]
    for x in faltan:
        print("PENDIENTE", x["id"] + ":", x["complemento_pendiente"])
    return 75 if faltan else 0


if __name__ == "__main__":
    sys.exit(main(Path(sys.argv[1]), sys.argv[2]))
