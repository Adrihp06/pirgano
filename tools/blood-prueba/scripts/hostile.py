"""Hostile pages (the shapes of the reviews of PR 4, 5 and 7) in each reader: hostile.py OUT PROGRAM...
Each run has 2 GB of address space for the program and 20 s."""
import os, resource, subprocess, sys, time, hashlib
from concurrent.futures import ThreadPoolExecutor
out, programs = sys.argv[1], sys.argv[2:]
os.makedirs(out, exist_ok=True)
T = lambda rows: "<main><p>antes</p><table>" + rows + "</table><p>despues</p></main>"
N = 10_000
shapes = {
    "pr7-rowspan-10000": T("<tr>" + "<td>a</td>" * (N - 1) + "<td rowspan=65534>z</td></tr>" + "<tr><td>b</td></tr>" * N),
    "colspan-max": T("<tr><td colspan=9999999999>a</td></tr>" * 200),
    "rowspan-max": T("<tr><td rowspan=9999999999>a</td><td>b</td></tr>" * 200),
    "span-1000x65534": T("<tr>" + "<td colspan=1000 rowspan=65534>a</td>" * 50 + "</tr>" + "<tr><td>b</td></tr>" * 2000),
    "cell-wide": T("<tr><td>" + "palabra " * 300_000 + "</td><td>b</td></tr>" + "<tr><td>c</td><td>d</td></tr>" * 2000),
    "ragged": T("".join("<tr>" + "<td>x</td>" * (i % 60) + "</tr>" for i in range(20_000))),
    "nested-tables-500": "<main>" + "<table><tr><td>a" * 500 + "</td></tr></table>" * 500 + "</main>",
    "nested-tables-5000": "<main>" + "<table><tr><td>a" * 5000 + "</main>",
    "b-i-20000": "<main>" + "<b><i>" * 20_000 + "x</main>",
    "b-i-crossed": "<main>" + "<b><p><i>x</b></i></p>" * 5000 + "</main>",
    "div-200000": "<main>" + "<div>" * 200_000 + "x</main>",
    "div-closed-50000": "<main>" + "<div>" * 50_000 + "x" + "</div>" * 50_000 + "</main>",
    "span-100000": "<main>" + "<span>" * 100_000 + "x</main>",
    "ul-20000": "<main>" + "<ul><li>a" * 20_000 + "</main>",
    "blockquote-20000": "<main>" + "<blockquote>a" * 20_000 + "</main>",
    "a-50000": "<main>" + "<a href=/x>y" * 50_000 + "</main>",
    "font-attrs": "<main>" + "".join(f"<font size={i}>" for i in range(20_000)) + "x</main>",
    "attrs-100000": "<main " + " ".join(f"a{i}=1" for i in range(100_000)) + ">x</main>",
    "attr-4mb": "<main><a href='" + "x" * 4_000_000 + "'>y</a></main>",
    "japanese-1mb": "<main><p>" + "東京の歴史的な寺院を訪れる旅行者は多い。" * 17_000 + "</p></main>",
    "empty-divs": "<main>" + "<div></div>" * 300_000 + "fin</main>",
    "celda-br-una": T("<tr><td>a<br>b</td></tr>" * 20_000),
    "celda-p": T("<tr><td><p>a</p><p>b</p></td><td>c</td></tr>" * 20_000),
    "rowspan-vacias": T("<tr><td rowspan=3></td><td></td></tr><tr></tr><tr></tr>" * 10_000),
    "entities": "<main>" + "&amp;&notit;&#x41;&" * 200_000 + "</main>",
    "comment-open": "<main>a<!--" + "-" * 3_000_000,
    "lt-4mb": "<main>" + "<" * 4_000_000,
    "newlines": "<main><pre>" + "\n" * 3_000_000 + "x</pre></main>",
    "script-open": "<main>a<script>" + "<!--<script>" * 200_000,
    "title-svg": "<main>" + "<svg><title><p>" * 5000 + "</main>",
    "template-10000": "<main>" + "<template>" * 10_000 + "x</main>",
    "select-nested": "<main>" + "<select><option>a" * 20_000 + "</main>",
    "names-100000": "<main>" + "".join(f"<x{i}>" for i in range(20_000)) + "x</main>",
    "stars": "<main><p>" + "*_`[]" * 400_000 + "</p></main>",
    "nul": "<main>" + "\0a" * 1_000_000 + "</main>",
}
for n, t in shapes.items():
    open(f"{out}/{n}.html", "w").write(t)

def run(job):
    prog, name = job
    t = time.time()
    limit = lambda: resource.setrlimit(resource.RLIMIT_AS, (2 << 30, 2 << 30))
    p = subprocess.Popen(["/usr/bin/env", "python3", "-I", "-c", WRAP, prog, f"{out}/{name}.html"], stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    a, b = p.communicate()
    code, rss, sec = (b.decode().split("\n")[-2] or "? ? ?").split()
    return code, int(rss) // 1024, float(sec), hashlib.md5(a).hexdigest()[:8], len(a)

WRAP = """
import resource, subprocess, sys, time
t = time.time()
try:
    r = subprocess.run([sys.argv[1], '--selector', 'main', sys.argv[2]], timeout=20, stderr=subprocess.DEVNULL,
        preexec_fn=lambda: resource.setrlimit(resource.RLIMIT_AS, (2 << 30, 2 << 30))).returncode
except subprocess.TimeoutExpired:
    r = 'timeout'
print(r, resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss, round(time.time() - t, 2), file=sys.stderr)
"""
jobs = [(p, n) for n in shapes for p in programs]
with ThreadPoolExecutor(4) as ex:
    got = dict(zip(jobs, ex.map(run, jobs)))
print("shape\t" + "\t".join("exit MB s bytes" for _ in programs) + "\tsame")
for n in shapes:
    row = [got[p, n] for p in programs]
    print(n + "\t" + "\t".join(f"{r[0]} {r[1]} {r[2]} {r[4]}" for r in row) + "\t" + ("yes" if len({r[3] for r in row}) == 1 else "NO"))
