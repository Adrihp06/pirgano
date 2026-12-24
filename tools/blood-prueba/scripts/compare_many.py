"""Run two programs over many files and report where they differ: compare_many.py RUST BLOOD ARGS -- FILES..."""
import subprocess, sys
from concurrent.futures import ThreadPoolExecutor
rust, blood = sys.argv[1:3]
cut = sys.argv.index("--")
opts, files = sys.argv[3:cut], sys.argv[cut + 1:]

def run(prog, batch):
    r = subprocess.run([prog, *opts, *batch], capture_output=True, timeout=100)
    out = r.stdout.split(b"\0")
    if r.returncode == 0 and len(out) == len(batch):
        return out
    if len(batch) == 1:
        return [b"!exit %d " % r.returncode + r.stderr[-200:]]
    return [run(prog, [f])[0] for f in batch]

batches = [files[i:i + 50] for i in range(0, len(files), 50)]
with ThreadPoolExecutor(6) as ex:
    a = [x for b in ex.map(lambda b: run(rust, b), batches) for x in b]
    b = [x for y in ex.map(lambda b: run(blood, b), batches) for x in y]
bad = [(f, x, y) for f, x, y in zip(files, a, b) if x != y]
print("files", len(files), "same", len(files) - len(bad), "different", len(bad),
      "rust failures", sum(x.startswith(b"!exit ") for x in a), "blood failures", sum(y.startswith(b"!exit ") for y in b))
for f, x, y in bad[:15]:
    k = next((i for i in range(min(len(x), len(y))) if x[i] != y[i]), min(len(x), len(y)))
    print(f.split("/")[-1], "at", k, "\n  rust ", x[max(0, k - 60):k + 80], "\n  blood", y[max(0, k - 60):k + 80])
