"""Real pages in other encodings, plus random bytes: encodings.py PAGES OUT RUST BLOOD"""
import glob, os, random, re, subprocess, sys
from concurrent.futures import ThreadPoolExecutor
pages, out, rust, blood = sys.argv[1:]
os.makedirs(out, exist_ok=True)
rnd = random.Random(3)
names = {"windows-1250": "cp1250", "windows-1251": "cp1251", "windows-1252": "cp1252", "windows-1253": "cp1253", "windows-1254": "cp1254",
         "windows-1255": "cp1255", "windows-1256": "cp1256", "windows-874": "cp874", "iso-8859-2": "iso8859-2", "iso-8859-15": "iso8859-15",
         "koi8-r": "koi8-r", "macintosh": "mac-roman", "shift_jis": "cp932", "euc-jp": "euc_jp", "euc-kr": "cp949", "gbk": "gbk", "gb18030": "gb18030",
         "big5": "big5", "utf-16le": "utf-16-le", "utf-16be": "utf-16-be", "utf-8": "utf-8", "iso-2022-jp": "iso2022_jp"}
jobs = []
files = sorted(glob.glob(pages + "/*.html"))
texts = [re.sub(r"(?i)charset", "charsex", open(f, encoding="utf-8", errors="replace").read()[:60000]) for f in rnd.sample(files, 40)]
for label, codec in names.items():
    # Pages that use most of their letters in this encoding; the rest become entities.
    best = sorted(texts, key=lambda t: sum(len(c.encode(codec, "ignore")) > 0 for c in t if ord(c) > 127), reverse=True)[:6]
    for n, t in enumerate(best):
        data = t.encode(codec, "xmlcharrefreplace")
        for how in ("header", "meta"):
            body = data if how == "header" else f'<meta charset="{label}">'.encode() + data
            f = f"{out}/{label}-{n}-{how}.html"
            open(f, "wb").write(body)
            jobs.append((f, f"text/html; charset={label}" if how == "header" else "text/html", label))
    noise = bytes(rnd.randrange(256) if rnd.random() < .5 else rnd.randrange(32, 127) for _ in range(20000)).replace(b"<", b" ")
    f = f"{out}/{label}-noise.html"
    open(f, "wb").write(noise)
    jobs.append((f, f"text/html; charset={label}", label + " noise"))
for n, t in enumerate(texts[:20]):  # no declaration: UTF-8, broken UTF-8 or windows-1252
    for kind, data in (("utf8", t.encode()), ("cut", t.encode()[:5000] + b"\xe9 \xff" + t.encode()[5000:]), ("latin", t.encode("cp1252", "replace"))):
        f = f"{out}/none-{kind}-{n}.html"
        open(f, "wb").write(data)
        jobs.append((f, "text/html", "none " + kind))

def one(job):
    f, kind, label = job
    a, b = (subprocess.run([p, "--type", kind, "--selector", "body", f], capture_output=True, timeout=60) for p in (rust, blood))
    return label, a.stdout == b.stdout and a.returncode == b.returncode, f

with ThreadPoolExecutor(6) as ex:
    got = list(ex.map(one, jobs))
for label in dict.fromkeys(g[0] for g in got):
    mine = [g for g in got if g[0] == label]
    print(label, f"{sum(g[1] for g in mine)}/{len(mine)}", next((g[2].split("/")[-1] for g in mine if not g[1]), ""))
