"""One fresh CLI per index, rotating engine order. Includes startup, robots, listing and PDF."""
import argparse
import json
from pathlib import Path
import statistics
import subprocess
import sys
import time

HERE = Path(__file__).resolve().parent
# Transcribed from the BOE HTML notices, independently of both PDF parsers.
REFERENCE = {
    "19": ("33965", "02012026AM01", "640.248,00", "15:00 horas del 30 de octubre de 2026"),
    "21": ("34244", "202635000004", "4.106.665,20", "23:59 horas del 13 de noviembre de 2026"),
    "30": ("35459", "LIC-26-008", "68.536,65", "23:59 horas del 30 de octubre de 2026"),
}
parser = argparse.ArgumentParser()
parser.add_argument("--bin", default="pirgano")
parser.add_argument("--out", type=Path, required=True)
parser.add_argument("--rounds", type=int, default=1, choices=range(1, 6))
args = parser.parse_args()
timings = {name: [] for name in ("pirgano", "python", "langchain")}
with args.out.open("x") as f:
    for n in range(args.rounds):
        for i, (day, (doc, *expected)) in enumerate(REFERENCE.items()):
            url = f"https://www.boe.es/boe/dias/2026/10/{day}/"
            cmds = [
                ("pirgano", [args.bin, "scrape", url, "--recipe", HERE / "boe.toml"]),
                ("python", [sys.executable, HERE / "bot.py", url, "--plain"]),
                ("langchain", [sys.executable, HERE / "bot.py", url]),
            ]
            offset = (i + n) % len(cmds)
            for name, cmd in cmds[offset:] + cmds[:offset]:
                start = time.perf_counter()
                proc = subprocess.run(cmd, capture_output=True, timeout=70)
                elapsed = time.perf_counter() - start
                rows = json.loads(proc.stdout or b'{"rows":[]}')["rows"]
                link = url + f"pdfs/BOE-B-2026-{doc}.pdf"
                matched = [r for r in rows if r.get("pdf") == link]
                row = matched[0] if matched else {}
                fields = [row.get(k) for k in ("expediente", "valor_estimado_eur", "plazo")]
                correct = sum(x == y for x, y in zip(expected, fields))
                ok = len(rows) == len(matched) == 1 and correct == 3 and not proc.returncode
                result = dict(engine=name, day=day, seconds=elapsed, correct=correct, ok=ok,
                              rows=rows, error=proc.stderr.decode(errors="replace")[-500:])
                print(json.dumps(result, ensure_ascii=False), file=f, flush=True)
                print(name, day, round(elapsed, 3), correct, ok, flush=True)
                if ok:
                    timings[name].append(elapsed)
                time.sleep(1)
for name, times in timings.items():
    print(name, len(times), statistics.median(times) if times else None)
if any(len(t) != len(REFERENCE) * args.rounds for t in timings.values()):
    sys.exit("Incomplete comparison. Check raw results.")
