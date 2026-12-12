#!/usr/bin/env python3
"""Build the ranking regression fixture from recorded general searches and their grades.

usage: make_ranking_fixtures.py REC_DIR GRADES.json OUT.json [--queries N]

REC_DIR holds FusionRecord files written with PIRGANO_RECORD_DIR; GRADES.json maps
"<query>\t<url>" to 0/1/2 (LLM judge). The fixture keeps the first N queries (sorted by name)
with every provider list cut to 10 hits and snippets to 200 characters. Social posts with a
person's handle (bsky.app/profile, mastodon /@user) are dropped so no personal data lands in the
repo. Grades of the kept URLs go along; the test fails if replayed DCG@10 drops.
"""
import json, glob, sys, os

rec_dir, grades_path, out_path = sys.argv[1:4]
n = int(sys.argv[sys.argv.index("--queries") + 1]) if "--queries" in sys.argv else 24
grades = json.load(open(grades_path))

def personal(url):
    return "bsky.app/profile" in url or "/@" in url

cases = []
for f in sorted(glob.glob(os.path.join(rec_dir, "*.json")), key=lambda p: json.load(open(p))["queries"][0])[:n]:
    rec = json.load(open(f))
    q = rec["queries"][0]
    batches = []
    for src, hits in rec["batches"]:
        kept = [dict(h, snippet=h["snippet"][:200]) for h in hits if not personal(h["url"])][:10]
        if kept:
            batches.append([src, kept])
    rec["batches"] = batches
    urls = {h["url"] for _, hs in batches for h in hs}
    cases.append({"record": rec, "grades": {u: grades.get(q + "\t" + u, 0) for u in urls}})
json.dump({"about": "Recorded general searches + LLM grades (0/1/2). See scripts/make_ranking_fixtures.py.",
           "cases": cases}, open(out_path, "w"), ensure_ascii=False, separators=(",", ":"))
print(f"{len(cases)} cases, {sum(len(c['grades']) for c in cases)} graded URLs, {os.path.getsize(out_path)//1024} KB")
