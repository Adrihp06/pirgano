#!/usr/bin/env python3
"""Compara la lectura de PDF. Uso: pdf.py CARPETA BLOOD RUST"""
import sys, subprocess, glob, os, re, resource, time, concurrent.futures as cf
d, *bins = sys.argv[1:]
def lim(): resource.setrlimit(resource.RLIMIT_AS, (2 << 30, 2 << 30))
def run(b, f):
    t = time.time()
    try: p = subprocess.run([b, f], capture_output=True, timeout=15, preexec_fn=lim)
    except subprocess.TimeoutExpired: return "tiempo>15s", "", 15000
    st = "ok" if p.returncode == 0 else f"señal {-p.returncode}" if p.returncode < 0 else f"error {p.returncode}: " + p.stderr.decode("utf8", "replace").strip().replace("\n", " ")[-90:]
    return st, p.stdout.decode("utf8", "replace"), round((time.time() - t) * 1000)
def one(f): return os.path.basename(f), [run(b, f) for b in bins]
with cf.ThreadPoolExecutor(4) as ex:
    for n, (a, b) in ex.map(one, sorted(glob.glob(d + "/*"))):
        w = [re.findall(r"\w+", x[1]) for x in (a, b)]; com = len(set(w[0]) & set(w[1])) / max(1, len(set(w[1])))
        print(n, a[0], len(w[0]), a[2], b[0], len(w[1]), b[2], f"{com:.2f}", sep="\t")
