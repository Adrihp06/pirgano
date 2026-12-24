"""Deepest nesting each reader survives: depth.py OUT PROGRAM... (stack of 8 MB and of 2 MB)"""
import resource, subprocess, sys
out, programs = sys.argv[1], sys.argv[2:]
for stack in (8, 2):
    for tag in ("div", "b", "span"):
        row = []
        for p in programs:
            lo, hi = 100, 60_000
            while hi - lo > max(20, lo // 20):
                n = (lo + hi) // 2
                f = f"{out}/depth.html"
                open(f, "w").write("<main>" + f"<{tag}>" * n + "x</main>")
                args = [p, "main", out, f] if "oracle" in p else [p, "--selector", "main", f]
                try:
                    ok = subprocess.run(args, capture_output=True, timeout=20, preexec_fn=lambda: resource.setrlimit(resource.RLIMIT_STACK, (stack << 20, resource.RLIM_INFINITY))).returncode == 0
                except subprocess.TimeoutExpired:
                    ok = False
                lo, hi = (n, hi) if ok else (lo, n)
            row.append(lo)
        print(stack, "MB", tag, *row)
