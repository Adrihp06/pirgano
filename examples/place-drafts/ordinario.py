"""Transforma la auditoría ordinaria al contrato compartido de identidad y salida."""

import json
import os
import sys
from datetime import datetime, timezone
from pathlib import Path

from actividad import contexto_fuentes
from alcance import firma, vincular
from entrada import leer_jsonl
from reproducir import codificar, ejecutar, escribir
from revisar_pares import proponer


def preparar(d, hoy):
    for x in leer_jsonl(d / "borradores.jsonl"):
        ident = x["id"]
        r = json.loads((d / "lugares" / (ident + ".json")).read_text())
        pags = [
            (
                p,
                (d / "paginas" / ident / f"{p['n']}.md")
                .read_text()
                .split("\n---\n", 1)[1],
            )
            for p in r["paginas"]
            if p["filtro"]["respuesta"] == "es del lugar"
        ]
        paginas = contexto_fuentes(r["lugar"], pags, hoy)["paginas"]
        pares = {}
        for j, s in enumerate(x["frases"], 1):
            pares[f"S{j}"] = {
                "es": s["es"],
                "en": s["frase"],
                "bloque": s["bloque"],
                "citas": [x["hechos"][k]["cita"] for k in s["hechos"]],
            }
        for j, p in enumerate(x["practicos"], 1):
            pares[f"P{j}"] = {
                "es": p["aviso_es"],
                "en": p["aviso_en"],
                "bloque": "aviso",
                "url": p["url"],
                "fecha": p["consultado"],
                "citas": [p["cita"]] + [q["cita"] for q in p.get("condiciones", [])],
            }
        base = vincular(x) | {
            "incluidos": pares,
            "descartes": {},
            "buscado": x["buscado"],
            "fuentes_miradas": x["fuentes_miradas"],
        }
        yield {
            "base": base,
            "previo": base,
            "lugar": r["lugar"],
            "identidad": r.get("identidad") or {},
            "textos": [t for _, t in pags],
            "dictamen": x["prueba_identidad"],
            "paginas": paginas,
            "opciones": [],
        }


def main(d):
    os.environ["FICHAS_REGISTRO"] = str(d / "complementos.jsonl")
    from modelo import pide_json

    hoy = datetime.now(timezone.utc).date().isoformat()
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
                if valida(v):
                    raise ValueError("respuesta incompatible")
                return v
            v, error = pide_json(
                prompt,
                json.dumps(data, ensure_ascii=False),
                nivel,
                nombre,
                y["id"],
                valida,
            )
            if error:
                raise ValueError(error)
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
    ejecutar(preparar(d, hoy), destino, hoy, generar=generar)
    for fase in ("identidad.jsonl", "salida.jsonl"):
        escribir(d / fase, (destino / fase).read_text())


if __name__ == "__main__":
    main(Path(sys.argv[1]))
