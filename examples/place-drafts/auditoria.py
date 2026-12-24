import hashlib
import json
import os
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

D = Path(sys.argv[1]).resolve()
os.environ["FICHAS_REGISTRO"] = str(D / "audit-llamadas.jsonl")
from modelo import pide_json

sis = (Path(__file__).parent / "instrucciones/auditoria.txt").read_text()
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
    k = hashlib.sha256((sis + m).encode()).hexdigest()
    out = A / f.name
    if out.exists() and json.loads(out.read_text())["hash"] == k:
        return

    def valida(v):
        if (
            not isinstance(v, dict)
            or set(v) != set(items)
            or any(
                not isinstance(v[i], dict)
                or set(v[i]) != ({"en", "es"} if i.startswith("S") else {"dato"})
                or not all(isinstance(s, str) for s in v[i].values())
                for i in items
            )
        ):
            return "claves incompletas"

    v, err = pide_json(sis, m, "high", "auditoria", r["id"], valida)
    if err:
        raise ValueError(err)
    out.write_text(
        json.dumps({"hash": k, "resultado": v}, ensure_ascii=False, indent=1)
    )
    print(r["lugar"]["name"], sum(any(x.values()) for x in v.values()), flush=True)


with ThreadPoolExecutor(6) as pool:
    list(pool.map(audita, sorted((D / "lugares").glob("*.json"))))
