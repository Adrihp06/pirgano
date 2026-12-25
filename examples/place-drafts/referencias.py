"""Fuentes que citan los artículos y datos con referencia de Wikidata. Sirven para contrastar lo que dice
Wikipedia, que por sí sola no basta, sin buscar en la web.
  referencias.py ARTICULOS.json SALIDA.json   -> {url del artículo: [[texto que apoya, [direcciones]]]}"""

import html
import json
import re
import sys
import time
import urllib.parse
import urllib.request
from collections import defaultdict
from pathlib import Path

RITMO = 6.5
ANTES = 500  # caracteres anteriores a una nota que se le atribuyen
WEB = re.compile(r"https?://[^\s|\]\}<>\"]+")


def pide(url):
    for v in range(4):
        try:
            with urllib.request.urlopen(
                urllib.request.Request(
                    url, headers={"User-Agent": "research-fetch/1.0"}
                ),
                timeout=60,
            ) as r:
                return json.load(r)
        except (OSError, ValueError):
            time.sleep(RITMO * (v + 2))
    return {}


def direcciones(t):
    """Las de una nota, sin las copias de archivo si está la original."""
    v = [html.unescape(u).rstrip(".,;)'") for u in WEB.findall(t)]
    return [u for u in v if "web.archive.org" not in u] or v


def llano(t):
    """Texto de un artículo sin sus marcas."""
    t = re.sub(r"<!--.*?-->|<[^>]*>", " ", t, flags=re.DOTALL)
    t = re.sub(r"\[\[(?:[^\]|]*\|)?([^\]]*)\]\]", r"\1", t)
    t = re.sub(r"\{\{|\}\}|'{2,}|\||=", " ", t)
    return re.sub(r"\s+", " ", html.unescape(t)).strip()


def notas(t):
    """[[texto anterior a cada nota, direcciones]], y al final las del artículo entero."""
    nombradas, sueltas, out = {}, [], []
    marca = re.compile(
        r"<ref(?P<a>[^>/]*)/>|<ref(?P<b>[^>]*)>(?P<c>.*?)</ref>",
        re.DOTALL | re.IGNORECASE,
    )
    clave = lambda a: (re.search(r"name\s*=\s*[\"']?([^\"'/>]+)", a or "") or ["", ""])[
        1
    ].strip()
    M = list(marca.finditer(t))
    for m in M:
        if m["c"] and clave(m["b"]):
            nombradas[clave(m["b"])] = direcciones(m["c"])
    for m in M:
        u = direcciones(m["c"]) if m["c"] else nombradas.get(clave(m["a"]), [])
        if not u:
            continue
        previo = marca.sub(" ", t[max(0, m.start() - 4 * ANTES) : m.start()])
        previo = llano(previo.rsplit("\n", 1)[-1])[-ANTES:]
        out.append([previo, u])
    vistas = {u for _, v in out for u in v}
    sueltas = [u for u in direcciones(marca.sub(" ", t)) if u not in vistas]
    return [*out, ["", list(dict.fromkeys(sueltas))[:8]]]


def main(articulos, salida):
    por = defaultdict(dict)
    for v in json.loads(Path(articulos).read_text()).values():
        for a in v:
            p = urllib.parse.urlsplit(a["url"])
            titulo = urllib.parse.unquote(p.path.removeprefix("/wiki/"))
            por[p.netloc][titulo.replace("_", " ")] = a["url"]
    out, ultima = {}, 0
    for sitio, T in por.items():
        t = sorted(T)
        for n in range(0, len(t), 20):
            time.sleep(max(0, ultima + RITMO - time.time()))
            ultima = time.time()
            d = pide(
                f"https://{sitio}/w/api.php?"
                + urllib.parse.urlencode(
                    {
                        "action": "query",
                        "prop": "revisions",
                        "rvprop": "content",
                        "rvslots": "main",
                        "redirects": 1,
                        "titles": "|".join(t[n : n + 20]),
                        "format": "json",
                        "formatversion": 2,
                        "maxlag": 5,
                    }
                )
            ).get("query", {})
            de = {x["to"]: x["from"] for x in d.get("normalized", [])}
            de |= {
                x["to"]: de.get(x["from"], x["from"]) for x in d.get("redirects", [])
            }
            for p in d.get("pages", []):
                nombre = de.get(p["title"], p["title"])
                if nombre in T and p.get("revisions"):
                    out[T[nombre]] = notas(
                        p["revisions"][0]["slots"]["main"]["content"]
                    )
    Path(salida).write_text(json.dumps(out, ensure_ascii=False))
    print(f"artículos con sus fuentes: {len(out)} de {sum(map(len, por.values()))}")


if __name__ == "__main__":
    main(*sys.argv[1:])
