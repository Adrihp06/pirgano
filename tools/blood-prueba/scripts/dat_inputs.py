"""Write each document of the WPT tree-construction tests as a file: dat_inputs.py DATDIR OUTDIR"""
import glob, os, sys
src, out = sys.argv[1:]
os.makedirs(out, exist_ok=True)
n = 0
for f in sorted(glob.glob(src + "/*.dat")):
    for block in open(f, "rb").read().split(b"#data\n")[1:]:
        body, _, rest = block.partition(b"\n#errors")
        if b"#document-fragment" in rest:
            continue
        name = os.path.basename(f)[:-4]
        # Without letters outside the tags the Markdown would say little about the tree, so mark the cells.
        open(f"{out}/{name}-{n:05}.html", "wb").write(body)
        n += 1
print(n)
