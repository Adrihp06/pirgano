import json
import os
import subprocess
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory


class Ordinario(unittest.TestCase):
    def setUp(self):
        t = TemporaryDirectory()
        self.addCleanup(t.cleanup)
        self.d = Path(t.name)
        self.catalogo = self.d / "entrada"
        self.catalogo.write_text(
            json.dumps(
                {
                    "id": "oak",
                    "nombre": "Oak Abbey",
                    "tipo": "culture.worship",
                    "pais": "GB",
                    "lat": 0,
                    "lon": 0,
                }
            )
        )
        self.bin = self.d / "pirgano"
        self.bin.write_text("""#!/usr/bin/env python3
import sys,json,os
from pathlib import Path
out=Path(sys.argv[sys.argv.index('--output')+1])
out.write_text(json.dumps({'id':'oak','status':'none','pages':[]})+'\\n')
""")
        self.bin.chmod(0o700)

    def lanzar(self, d="lote", **env):
        return subprocess.run(
            [
                "bash",
                str(Path(__file__).with_name("fichas.sh")),
                str(self.catalogo),
                str(self.d / d),
                "1",
            ],
            env=os.environ
            | {
                "HOME": str(self.d),
                "XDG_CACHE_HOME": str(self.d),
                "PIRGANO": str(self.bin),
                "FICHAS_PI": "/bin/false",
                "FICHAS_MODELO": "synthetic",
                "PYTHONPATH": str(self.d),
            }
            | env,
            capture_output=True,
            text=True,
            check=False,
            timeout=20,
        )

    def test_vacio(self):
        r = self.lanzar()
        self.assertEqual(r.returncode, 0, r.stderr)
        for nombre in ("identidad", "salida"):
            self.assertTrue((self.d / "lote" / f"{nombre}.jsonl").exists(), nombre)

    def ejemplo(self):
        self.bin.write_text("""#!/usr/bin/env python3
import sys,json,os,datetime
from pathlib import Path
out=Path(sys.argv[sys.argv.index('--output')+1])
text='Oak Abbey is an abbey in Bayside.\\nOak Abbey hosts concerts.\\nThe route is not suitable for visitors with limited mobility.'
text=text.replace("Oak Abbey hosts concerts.",os.getenv("ACT_EN","Oak Abbey hosts concerts."))
if os.getenv('CIERRE'):text+='\\nOak Abbey closed permanently.'
pg=dict(url='https://example.org/',title='Oak Abbey',content=text,retrieved_at=datetime.datetime.now(datetime.timezone.utc).date().isoformat())
if os.getenv('SIN_FECHA'):pg.pop('retrieved_at')
out.write_text(json.dumps(dict(id='oak',status='official',identity=dict(label='Oak Abbey',wikidata='Q1',distance_km=0),pages=[pg]))+'\\n')
with (out.parent/'busquedas').open('a') as f:print('consulta',file=f)
""")
        (self.d / "sitecustomize.py").write_text("""
import sys,types,json,os
from pathlib import Path
m=types.ModuleType("modelo")
m.SinSaldo=m.SinRespuesta=RuntimeError
def pedir(s,msg,n,e,id,valida):
 q="Oak Abbey is an abbey in Bayside."
 c=os.getenv("ACT_EN","Oak Abbey hosts concerts.")
 ok={"veredicto":"ok"}
 with (Path.home()/"pasos").open("a") as f:print(e,file=f)
 if e=="completar":
    a=json.loads(msg)
    v={"es":"Ruta no apta para personas con movilidad reducida.","en":"The route is not suitable for visitors with limited mobility.","pruebas":[a["alerta"]]}
    extra=v|{"es":v["es"]+" Deben aparcar aquí.","en":v["en"]+" Drivers should park here."}
    v=[v,extra] if os.getenv("INVERTIR") else [extra,v]
 elif e=="validar-condiciones":
    if os.getenv("CORTAR"):sys.exit(42)
    v={"movilidad":""}
 elif e=="auditoria":
    lugar,entidad,items=json.loads(msg.partition("\\n")[0])
    q=items["S1"][2][0]
    v={"identidad":{"categoria":lugar["type"],"cita":q,"alcance":"mismo objeto","tipo":"","objeto":""}}
    v.update({k:dict(en="",es="",utilidad="",vigencia="") for k in items})
 else:
    v={"filtro":{"respuesta":"es del lugar","cita":q},"extraccion":{"hechos":[dict(tema="identidad",afirmacion=q,cita=q),dict(tema="uso",afirmacion=c,cita=c)],"practicos":[]},
    "contexto":{k:{"vale":"si"} for k in ("D1","D2")},"seleccion":{"clases":{"F1":"fondo","F2":"motivo"},"contradicciones":[]},
    "redaccion":{"resumen":[dict(frase=q,hechos=["F1"]),dict(frase=c,hechos=["F2"])],"por_que_ir":[]},
    "revision":{"S1":ok,"S2":ok},"repaso":{"S1":{"vale":"si"},"S2":{"vale":"si"}},"traduccion":{"S1":"La abadía Oak está en Bayside.","S2":os.getenv("ACT_ES","La abadía Oak acoge conciertos.")},"revision-traduccion":{"S1":ok,"S2":ok}}[e]
 return v,valida(v)
m.pide_json=pedir
sys.modules["modelo"]=m
""")

    def test_flujo(self):
        self.ejemplo()
        r = self.lanzar(CORTAR="1")
        self.assertEqual(r.returncode, 42, r.stdout + r.stderr)
        for d in ("lote", "lote", "limpia"):
            r = self.lanzar(d, INVERTIR="1" if d == "limpia" else "")
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        for f in ("salida.jsonl", "identidad.jsonl"):
            self.assertEqual(
                (self.d / "lote" / f).read_bytes(), (self.d / "limpia" / f).read_bytes()
            )
        self.assertEqual((self.d / "lote/busquedas").read_text().count("consulta"), 1)
        for paso in ["filtro", "extraccion", "auditoria", "completar"]:
            self.assertEqual(
                (self.d / "pasos").read_text().split().count(paso), 2, paso
            )
        y = json.loads((self.d / "lote/salida.jsonl").read_text())
        self.assertNotIn("Drivers", y["incluidos"]["C-movilidad"]["en"])
        self.assertEqual(set(y["incluidos"]), {"S1", "S2", "C-movilidad"})
        for k in ("CIERRE", "SIN_FECHA"):
            r = self.lanzar(k, **{k: "1"})
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertNotIn(
                "S2", json.loads((self.d / k / "salida.jsonl").read_text())["incluidos"]
            )

    def test_actividades(self):
        self.ejemplo()
        for j, (en, es) in enumerate(
            [
                ("Oak Abbey holds daily Mass.", "La abadía Oak celebra misas diarias."),
                (
                    "Oak Abbey is open for worship.",
                    "La abadía Oak está abierta al culto.",
                ),
                (
                    "Oak Abbey offers guided tours.",
                    "La abadía Oak ofrece visitas guiadas.",
                ),
            ]
        ):
            for cierre in ("", "1"):
                d = f"caso-{j}-{cierre}"
                r = self.lanzar(d, ACT_EN=en, ACT_ES=es, CIERRE=cierre)
                self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
                pares = json.loads((self.d / d / "salida.jsonl").read_text())[
                    "incluidos"
                ]
                self.assertIn("S1", pares)
                self.assertEqual("S2" in pares, not cierre, (en, pares))
