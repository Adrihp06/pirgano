"""Revisión local de capturas congeladas. No llama al proveedor ni a la red."""

import json
import re
import sys
from datetime import date
from pathlib import Path

from actividad import actividad
from afirmaciones import huellas
from alcance import abstencion, bloqueo, firma, reanudar, retencion, vinculo
from condiciones import pendientes, vigilar
from contraste import completar_aviso
from entrada import leer_jsonl
from sujeto import normal


def escribir(ruta, valor):
    tmp = ruta.with_suffix(".partial")
    tmp.write_text(valor)
    tmp.replace(ruta)


def codificar(x):
    return json.dumps(x, ensure_ascii=False) + "\n"


def compatible(f):
    b = f["base"]
    if (
        "soporte_nuevo" in b
        or "condiciones_pendientes" in b
        or "condiciones_pendientes" in f["previo"]
    ):
        raise ValueError("se esperaba identidad sin enriquecer")
    anterior = {k: v for k, v in f["previo"].items() if k != "soporte_nuevo"}
    if (
        anterior != b
        and anterior != abstencion(b)
        and not (retencion(anterior) and not anterior.get("incluidos"))
    ):
        raise ValueError("estado previo ajeno a la etapa de identidad")
    if f["previo"].get("vinculo") != vinculo(f["previo"]):
        raise ValueError("estado previo incompatible")
    if (
        any(
            f["previo"].get(k) != b[k]
            for k in ("id", "tipo", "nombre", "identidad", "alcance")
        )
        or f["lugar"]["id"] != b["id"]
        or b["vinculo"] != vinculo(b)
    ):
        raise ValueError("objeto o huella incompatible")


def evaluar(f):
    compatible(f)
    return reanudar(
        *(f[k] for k in ("base", "previo", "lugar", "identidad", "textos", "dictamen"))
    )


def elegir(y, paginas, hoy, h, opciones):
    clave = "C-" + h["clase"]
    if clave in y["incluidos"]:
        return y
    candidatos = {}
    for o in opciones:
        z = o["propuesta"]
        if h["linea"] not in z["pruebas"]:
            continue
        nuevo = completar_aviso(y, paginas, hoy, h, z, o["control"], clave)
        if clave not in nuevo["incluidos"]:
            continue
        par = nuevo["incluidos"][clave]
        texto = normal(par["en"] + " " + par["es"])
        fuente = normal(" ".join(par["citas"]))
        if h["clase"] == "movilidad":
            # No trasladar instrucciones al conductor ni inferir sentido de la pendiente.
            if re.search(r"motorhomes|autocaravanas|should park|deben aparcar", texto):
                continue
            if re.search(
                r"up a steep|down a steep|cuesta arriba|cuesta abajo", texto
            ) and not re.search(r"up a steep|down a steep|uphill|downhill", fuente):
                continue
            if (
                "drop off" in fuente
                and "pick up" not in fuente
                and re.search(r"pick up|recogida", texto)
            ):
                continue
        candidatos[firma(par)] = nuevo
    # Dos propuestas distintas y defendibles requieren arbitraje.
    return next(iter(candidatos.values())) if len(candidatos) == 1 else y


def enriquecer(y, f, hoy):
    if bloqueo(y) or not y.get("incluidos"):
        return y
    paginas = f["paginas"]
    out = vigilar(y, paginas)
    pares = dict(out["incluidos"])
    bajas = dict(out["descartes"])
    vetos = set(out.get("vetos", []))
    for k, z in list(pares.items()):
        if motivo := actividad(
            z["en"],
            z["es"],
            nombre=y["nombre"],
            paginas=paginas,
            hoy=hoy,
            citas=z.get("citas", []),
        ):
            bajas[k] = [motivo]
            vetos.update(huellas(z))
            del pares[k]
    out = out | {"incluidos": pares, "descartes": bajas, "vetos": sorted(vetos)}
    for h in pendientes(paginas, pares):
        out = elegir(out, paginas, hoy, h, f["opciones"])
    return out


def ejecutar(filas, dest, hoy, despues=None, generar=None):
    date.fromisoformat(hoy)
    filas = list(filas)
    if not filas or len({f["base"]["id"] for f in filas}) != len(filas):
        raise ValueError("entrada vacía o repetida")
    for f in filas:
        compatible(f)
    dest = Path(dest)
    dest.mkdir(parents=True, exist_ok=True, mode=0o700)
    manifiesto = dest / "entrada.sha256"
    sello = firma("revision-2", hoy, codificar(filas))
    if manifiesto.exists():
        if manifiesto.read_text() != sello:
            raise ValueError("entrada incompatible con la ejecución guardada")
    elif any(dest.iterdir()):
        raise ValueError("directorio sin manifiesto")
    else:
        escribir(manifiesto, sello)
    estados = []
    for fase in ("identidad", "salida"):
        carpeta = dest / fase
        carpeta.mkdir(exist_ok=True)
        registros = []
        for n, f in enumerate(filas, 1):
            ruta = carpeta / f"{n}.json"
            if ruta.exists():
                firmado = json.loads(ruta.read_text())
                v = firmado["valor"]
                if firmado["firma"] != firma(sello, fase, n, v):
                    raise ValueError("estado dañado")
            else:
                if fase == "salida" and generar and not bloqueo(estados[n - 1]):
                    f = f | {"opciones": generar(estados[n - 1], f, hoy)}
                v = (
                    evaluar(f)
                    if fase == "identidad"
                    else enriquecer(estados[n - 1], f, hoy)
                )
                escribir(
                    ruta, codificar({"firma": firma(sello, fase, n, v), "valor": v})
                )
                if despues:
                    despues(fase, n)
            registros.append(v)
        if fase == "identidad":
            estados = registros
        escribir(dest / (fase + ".jsonl"), "".join(map(codificar, registros)))
    return registros


if __name__ == "__main__":
    ruta, dia, dest = sys.argv[1:]
    ejecutar(leer_jsonl(ruta), dest, dia)
