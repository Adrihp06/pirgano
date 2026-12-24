"""Speed and memory of the readers: measure.py LAUNCH PAGES OUT.tsv NAME=PROGRAM...
Programs take turns in random order. Every row is one sample; the summary gives median, P10 and P90."""
import glob, os, random, statistics, subprocess, sys, tempfile, time
launch, pages, out = sys.argv[1:4]
progs = dict(a.split("=", 1) for a in sys.argv[4:])
rnd = random.Random(1)
files = sorted(glob.glob(pages + "/*.html"), key=os.path.getsize)
chosen = {"small": files[len(files) // 10], "median": files[len(files) // 2], "large": files[len(files) * 9 // 10], "largest": files[-1]}
rows = []

def turn(rounds, one):
    for _ in range(rounds):
        order = list(progs)
        rnd.shuffle(order)
        for name in order:
            one(name, progs[name])

def start(kind, count, *args):
    def one(name, prog):
        r = subprocess.run([launch, str(count), prog, *args], capture_output=True, text=True, check=True)
        for line in r.stdout.split("\n")[:-1]:
            ns, kb, status = map(int, line.split())
            assert status == 0, (name, args)
            rows.append((name, "cold " + kind, "ms", ns / 1e6))
            rows.append((name, "memory " + kind, "MB", kb / 1024))
    return one

def warm(kind, page, count):
    def one(name, prog):
        r = subprocess.run([prog, "--selector", "body", "--quiet", "--repeat", str(count + 3), page], capture_output=True, text=True, check=True)
        rows.extend((name, "warm " + kind, "ms", int(x) / 1e6) for x in r.stderr.split()[3:])
    return one

def crowd(threads):
    def one(name, prog):
        env = dict(os.environ, BLOOD_THREADS=str(threads))
        r = subprocess.run([launch, "1", prog, "--selector", "body", "--threads", str(threads), "--repeat", "2", *files], capture_output=True, text=True, check=True, env=env)
        rows.append((name, f"memory {threads} at once", "MB", int(r.stdout.split()[1]) / 1024))
        r = subprocess.run([prog, "--selector", "body", "--threads", str(threads), "--repeat", "2", *files], capture_output=True, text=True, check=True, env=env)
        ns, size = map(int, r.stderr.split())
        rows.append((name, f"pages/s {threads} at once", "1/s", 2 * len(files) / (ns / 1e9)))
        sizes.add(size)
    return one

sizes = set()
load = os.getloadavg()[0]
for kind, page in chosen.items():
    turn(5, start(kind, 6, "--selector", "body", page))
    turn(5, warm(kind, page, 10 if kind != "largest" else 6))
for t in (1, 4, 8):
    turn(4, crowd(t))
with tempfile.TemporaryDirectory(dir=os.path.dirname(out)) as tmp:
    for name, prog in progs.items():
        subprocess.run([prog, "--cache", f"{tmp}/{name}.db", chosen["median"]], stdout=subprocess.DEVNULL, check=True)
    def hit(name, prog):
        start("cache hit", 6, "--cache", f"{tmp}/{name}.db", chosen["median"])(name, prog)
    turn(5, hit)
assert len(sizes) == 1, sizes
with open(out, "w") as f:
    f.write("program\tmeasure\tunit\tvalue\n")
    f.writelines(f"{a}\t{b}\t{c}\t{d:.4f}\n" for a, b, c, d in rows)
print(f"load before {load:.1f} after {os.getloadavg()[0]:.1f}", {k: os.path.getsize(v) for k, v in chosen.items()})
print("measure\t" + "\t".join(progs))
for m in dict.fromkeys(r[1] for r in rows):
    line = []
    for name in progs:
        v = sorted(r[3] for r in rows if r[0] == name and r[1] == m)
        line.append(f"{statistics.median(v):.2f} [{v[len(v) // 10]:.2f}-{v[len(v) * 9 // 10]:.2f}]")
    print(m + "\t" + "\t".join(line))
