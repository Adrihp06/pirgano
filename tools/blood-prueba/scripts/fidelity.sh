#!/bin/bash
# fidelity.sh PAGES OUT ORACLE RUST BLOOD: Markdown of every page and selector with the three programs.
pages=$1 out=$2 oracle=$3 rust=$4 blood=$5
[ -x "$oracle" ] && [ -x "$rust" ] && [ -x "$blood" ] || { echo "need three programs"; exit 2; }
mkdir -p "$out"/{oracle,rust,blood}
for s in main article body; do
  # The oracle is slow when nothing matches (it falls back to trafilatura), so its output is kept.
  for f in "$pages"/*.html; do [ -e "$out/oracle/$(basename "$f" .html).$s.md" ] || echo "$f"; done |
    xargs -r -P4 -n8 "$oracle" $s "$out/oracle" 2> /dev/null
done
one() { # program dir page selector
  n=$(basename "$3" .html)
  timeout 60 "$1" "$3" --selector "$4" > "$2/$n.$4.md" 2> "$2/$n.$4.err" || echo "rc=$? $3 $4" >> "$2/failures.txt"
  [ -s "$2/$n.$4.err" ] || rm -f "$2/$n.$4.err"
}
export -f one
rm -f "$out"/{rust,blood}/failures.txt
for s in main article body; do
  for f in "$pages"/*.html; do printf '%s\0' "$rust" "$out/rust" "$f" $s "$blood" "$out/blood" "$f" $s; done
done | xargs -0 -P6 -n4 bash -c 'one "$@"' _
python3 -I - "$out" <<'P'
import glob, os, sys
out = sys.argv[1]
for who in ("rust", "blood"):
    same = empty = 0
    p = f"{out}/{who}/failures.txt"
    failures = open(p).read() if os.path.exists(p) else ""
    diff = []
    for f in sorted(glob.glob(out + "/oracle/*.md")):
        a = open(f, "rb").read()
        g = f"{out}/{who}/{os.path.basename(f)}"
        page, selector = os.path.basename(f)[:-3].rsplit(".", 1)
        failed = f"/{page}.html {selector}\n" in failures  # a failed run leaves an empty file
        b = open(g, "rb").read() if os.path.exists(g) and not failed else None
        if a == b:
            same += 1
            empty += not a
        else:
            diff.append(os.path.basename(f))
    print(who, "same", same, "of which empty", empty, "different", len(diff), diff[:12])
    print("failures", failures.count("\n"), failures[:300])
P
