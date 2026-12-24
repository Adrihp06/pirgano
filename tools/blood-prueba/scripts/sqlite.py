#!/usr/bin/env python3
"""Lee y escribe la caché real de Pírgano (una copia) desde Blood y desde SQLite. Uso: sqlite.py COPIA.db BINARIO"""
import sys, sqlite3, subprocess, shutil, os, time
src, b = sys.argv[1:]; f = src + ".t"
for s in ("", "-wal", "-shm"):
    if os.path.exists(f + s): os.remove(f + s)
shutil.copy(src, f)
def lee(): return "".join("\t".join("-" if v is None else str(v) for v in r) + "\n" for r in sqlite3.connect(f).execute("SELECT url, page_json, etag, last_modified, expires_at FROM page_cache ORDER BY url")).encode()
p = subprocess.run([b, f, "lee"], capture_output=True); print("lectura idéntica:", p.stdout == lee(), len(p.stdout), "bytes", p.stderr[-200:])
c = sqlite3.connect(f); print("modo", c.execute("pragma journal_mode=wal").fetchone())
c.execute("insert or replace into page_cache(url,page_json,etag,last_modified,expires_at,updated_at) values('https://sqlite.test/','{}',null,null,1,1)"); c.commit()
p = subprocess.run([b, f, "lee"], capture_output=True); print("ve el WAL abierto por SQLite:", b"https://sqlite.test/" in p.stdout, p.stderr[-200:])
t = time.time(); p = subprocess.run([b, f, "uno", "500"], capture_output=True); print("500 escrituras", p.returncode, p.stderr[-200:], round((time.time() - t) * 1000), "ms")
print("SQLite las ve:", c.execute("select count(*) from page_cache where url like 'https://blood.test/uno/%'").fetchone(), c.execute("select page_json from page_cache where url='https://blood.test/uno/7'").fetchone())
# cuatro procesos de Blood y SQLite escribiendo a la vez
ps = [subprocess.Popen([b, f, f"p{i}", "200"], stdout=subprocess.PIPE, stderr=subprocess.PIPE) for i in range(4)]
c.execute("pragma busy_timeout=5000"); err = 0
for i in range(200):
    try: c.execute("insert or replace into page_cache(url,page_json,etag,last_modified,expires_at,updated_at) values(?,?,null,null,1,1)", (f"https://sq.test/{i}", "{}")); c.commit()
    except sqlite3.OperationalError as e: err += 1
for q in ps: o, e = q.communicate(); print("proceso", q.returncode, e[-120:])
print("a la vez: filas de Blood", c.execute("select count(*) from page_cache where url like 'https://blood.test/p%'").fetchone(), "de 800; errores de SQLite", err)
print("integridad", c.execute("pragma integrity_check").fetchone()); c.close(); print("lectura final idéntica:", subprocess.run([b, f, "lee"], capture_output=True).stdout == lee())
