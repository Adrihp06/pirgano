#!/usr/bin/env python3
"""Descarga una vez cada página de la lista si robots.txt lo permite (genérico y ClaudeBot).
Uso: descarga.py LISTA.tsv CARPETA   (columna 2 = URL, columna 5 = id)"""
import sys, urllib.request, urllib.robotparser, urllib.parse, json, os, concurrent.futures as cf, ssl
UA = "Mozilla/5.0 (compatible; page-reader/1.0)"
lista, out = sys.argv[1], sys.argv[2]; os.makedirs(out, exist_ok=True)
rows = [l.rstrip("\n").split("\t") for l in open(lista)][1:]
def get(u, cap=12 << 20):
    r = urllib.request.Request(u, headers={"User-Agent": UA, "Accept": "text/html,application/xhtml+xml,*/*;q=0.8", "Accept-Language": "en,es;q=0.8"})
    with urllib.request.urlopen(r, timeout=20) as f:
        return f.geturl(), f.headers.get("Content-Type", ""), f.read(cap)
def host(urls):
    res = []; o = urllib.parse.urlsplit(urls[0][1]); rp = urllib.robotparser.RobotFileParser(); why = None
    try: rp.parse(get(f"{o.scheme}://{o.netloc}/robots.txt", 1 << 20)[2].decode("utf-8", "replace").splitlines())
    except urllib.error.HTTPError as e:
        if e.code in (404, 410): rp.parse([])
        else: why = f"robots HTTP {e.code}"
    except Exception as e: why = f"robots ilegible {type(e).__name__}"
    for r in urls:
        u, i = r[1], r[4]; st = why
        if not st and not (rp.can_fetch("page-reader", u) and rp.can_fetch("ClaudeBot", u)): st = "robots prohíbe"
        if not st:
            try:
                fin, ct, b = get(u); st = "ok"
                open(f"{out}/{i}.html", "wb").write(b); json.dump({"url": fin, "ct": ct, "orig": u}, open(f"{out}/{i}.json", "w"))
            except Exception as e: st = f"error {type(e).__name__} {getattr(e,'code','')}"
        res.append((i, u, st))
    return res
by = {}
for r in rows: by.setdefault(urllib.parse.urlsplit(r[1]).netloc, []).append(r)
with cf.ThreadPoolExecutor(12) as ex:
    allr = [x for h in ex.map(host, by.values()) for x in h]
with open(f"{out}/estado.tsv", "w") as f:
    for x in allr: f.write("\t".join(x) + "\n")
import collections; print(collections.Counter(x[2] for x in allr))
