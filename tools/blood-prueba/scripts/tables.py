"""Random tables with merged cells: tables.py OUTDIR COUNT SEED"""
import os, random, sys
out, count, seed = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
rnd = random.Random(seed)
os.makedirs(out, exist_ok=True)
SPANS = ["0", "1", "2", "2", "3", "4", "7", "65534", "1000", "1001", "9999999999", "99999999999999999999999", "-1", "+2", " 3 ", "x", ""]
WORDS = ["cerrado", "9:00-14:00", "a|b", "<br>", "<b>x</b>", "<a href='/u'>enlace</a>", "東京", "&nbsp;", "\n", "\t", "<p>uno</p>", "<div>dos</div>", "\u2003", "*", "<ul><li>q</li></ul>", "<img src=i.png alt=z>", "<style>s</style>", "|", "\\|", "\ufdd0"]
def text(depth):
    n = rnd.choice([0, 1, 1, 1, 2, 3, 5, rnd.choice([1, 70, 400])])
    t = " ".join(rnd.choice(WORDS) for _ in range(n))
    return t + (table(depth + 1) if depth < 3 and rnd.random() < .06 else "")
def attrs():
    a = ""
    if rnd.random() < .3: a += f" colspan='{rnd.choice(SPANS)}'"
    if rnd.random() < .3: a += f" rowspan='{rnd.choice(SPANS)}'"
    if rnd.random() < .2: a += f" align={rnd.choice(['left', 'CENTER', 'right', 'justify'])}"
    if rnd.random() < .02: a += " hidden"
    return a
def table(depth=0):
    t = "<table>" + ("<caption>" + text(depth) + "</caption>" if rnd.random() < .2 else "")
    for part in rnd.choice([[""], ["thead", "tbody"], ["thead", "tbody", "tfoot"], ["tbody", "tbody"]]):
        t += f"<{part}>" if part else ""
        for _ in range(rnd.randrange(0, 7)):
            t += "<tr>"
            for _ in range(rnd.choice([0, 1, 2, 3, 4, 6])):
                c = rnd.choice(["td", "td", "td", "th"])
                t += f"<{c}{attrs()}>{text(depth)}</{c}>"
            t += "</tr>"
        t += f"</{part}>" if part else ""
    return t + "</table>"
for i in range(count):
    open(f"{out}/t{i:05}.html", "w").write("<title>t</title><main>" + "<p>y</p>".join(table() for _ in range(rnd.choice([1, 1, 2]))) + "</main>")
