import hashlib
import json
import os
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from alcance import firma_auditoria
from control import motivos, valida_revision

D = Path(sys.argv[1]).resolve()
os.environ["FICHAS_REGISTRO"] = str(D / "audit-llamadas.jsonl")
from modelo import pide_json

sis = (Path(__file__).parent / "instrucciones/auditoria.txt").read_text()
segundo = (Path(__file__).parent / "instrucciones/avisos.txt").read_text()
A = D / "auditoria"
A.mkdir(exist_ok=True)


def audita(f):
    r = json.loads(f.read_text())
    items = {
        f"S{i}": [s["frase"], s["es"], [r["hechos"][h]["cita"] for h in s["hechos"]]]
        for i, s in enumerate(r["en"]["frases"], 1)
    }
    items.update({f"P{i}": p for i, p in enumerate(r["practicos"], 1)})
    if not items:
        return
    m = (
        json.dumps([r["lugar"], r["identidad"], items], ensure_ascii=False)
        + "\n"
        + "\n".join(
            (D / "paginas" / r["id"] / f"{p['n']}.md").read_text()
            for p in r["paginas"]
            if p["filtro"]["respuesta"] == "es del lugar"
        )
    )
    contexto = firma_auditoria(r, D)
    k = hashlib.sha256((sis + segundo + m + contexto).encode()).hexdigest()
    out = A / f.name
    if out.exists() and json.loads(out.read_text())["hash"] == k:
        return

    def valida(v):
        return valida_revision(v, items)

    v, err = pide_json(sis, m, "high", "auditoria", r["id"], valida)
    if err:
        raise ValueError(err)
    avisos = {
        k: [v[k]["aviso_en"], v[k]["aviso_es"]]
        for k in items
        if k.startswith("P") and not motivos(v[k])
    }
    if avisos and not motivos(v["identidad"]):

        def formato(x):
            if (
                not isinstance(x, dict)
                or set(x) != set(avisos)
                or not all(isinstance(z, str) for z in x.values())
            ):
                return "faltan avisos"
            return ""

        revision, error = pide_json(
            segundo,
            json.dumps(avisos, ensure_ascii=False) + "\n" + m,
            "high",
            "revision-avisos",
            r["id"],
            formato,
        )
        for key in avisos:
            v[key]["traduccion"] = error or revision[key]
    out.write_text(
        json.dumps(
            {"hash": k, "resultado": v, "contexto": contexto},
            ensure_ascii=False,
            indent=1,
        )
    )
    print(r["lugar"]["name"], sum(bool(motivos(x)) for x in v.values()), flush=True)


with ThreadPoolExecutor(6) as pool:
    list(pool.map(audita, sorted((D / "lugares").glob("*.json"))))
