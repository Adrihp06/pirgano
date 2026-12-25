import json
import os
import subprocess
import unittest
from datetime import datetime, timedelta, timezone
from pathlib import Path
from tempfile import TemporaryDirectory

PIRGANO = """#!/usr/bin/env python3
import sys, json, os, datetime
from pathlib import Path
out = Path(sys.argv[sys.argv.index('--output') + 1])
dia = os.getenv('LEIDA') or datetime.datetime.now(datetime.timezone.utc).date().isoformat()
filas = []
for l in map(json.loads, sys.stdin):
    n = l['name']
    if os.getenv('VACIO'):
        filas.append(dict(id=l['id'], status='none', pages=[]))
        continue
    text = os.getenv('PRIMERA', '{} is an abbey in Bayside.').format(n)
    text += '\\n' + os.getenv('ACT_EN', '{} hosts concerts.').format(n)
    text += '\\nThe route is not suitable for visitors with limited mobility.'
    if os.getenv('CIERRE'):
        text += '\\nThe doors shut for good in May.'
    pg = dict(url='https://example.org/' + l['id'], title=n, content=text, retrieved_at=dia)
    if os.getenv('SIN_FECHA'):
        pg.pop('retrieved_at')
    filas.append(dict(id=l['id'], status='official', pages=[pg],
                      identity=dict(label=n, wikidata='Q-' + l['id'], distance_km=0,
                                    description=os.getenv('DESCRIPCION', ''),
                                    wikipedia={'en': pg['url']} if os.getenv('ARTICULO') else {})))
out.write_text(''.join(json.dumps(f) + '\\n' for f in filas))
if os.getenv('LEIDA'):
    t = datetime.datetime.fromisoformat(dia).timestamp()
    os.utime(out, (t, t))
with (out.parent / 'busquedas').open('a') as f:
    print('consulta', file=f)
"""

MODELO = """
import sys, types, json, os, io, urllib.request
urllib.request.urlopen = lambda *a, **k: io.BytesIO(b'{}')  # Sin red.
from pathlib import Path
m = types.ModuleType('modelo')
class SinSaldo(Exception): pass
class SinRespuesta(Exception): pass
class Agotada(SinRespuesta): pass
m.SinSaldo, m.SinRespuesta, m.Agotada = SinSaldo, SinRespuesta, Agotada
def pedir(s, msg, n, e, id, valida, rescate=True):
    ident = id.split('/')[0]
    nombre = ident.capitalize() + ' Abbey'
    q = os.getenv('PRIMERA', '{} is an abbey in Bayside.').format(nombre)
    c = os.getenv('ACT_EN', '{} hosts concerts.').format(nombre)
    ok = {'veredicto': 'ok'}
    with (Path.home() / 'pasos').open('a') as f:
        print(e, ident, file=f)
    veces = (Path.home() / 'pasos').read_text().split('\\n').count(e + ' ' + ident)
    if os.getenv('INVALIDA') == e + ' ' + ident:
        v = {'roto': 1}
        try:
            return v, valida(v) or 'roto'
        except KeyError:
            return None, 'roto'
    if os.getenv('CALLA') == e + ' ' + ident:
        raise SinRespuesta('no contesta')
    if e == 'completar':
        a = json.loads(msg)
        v = {'es': 'Ruta no apta para personas con movilidad reducida.',
             'en': 'The route is not suitable for visitors with limited mobility.', 'pruebas': [a['alerta']]}
        extra = v | {'es': v['es'] + ' Deben aparcar aquí.', 'en': v['en'] + ' Drivers should park here.'}
        if os.getenv('EMPATE'):
            extra = v | {'es': 'El recorrido no es apto para personas con movilidad limitada.',
                         'en': 'The path is unsuitable for people with limited mobility.'}
        v = [v, extra] if os.getenv('INVERTIR') else [extra, v]
    elif e == 'auditoria-arreglo':
        v = {k: dict(en=x['en'], es='La abadía se halla en Bayside.', citas=[]) for k, x in json.loads(msg.partition('\\n')[0]).items()}
    elif e == 'revision-avisos':
        v = dict.fromkeys(json.loads(msg.partition('\\n')[0]), os.getenv('REPARO', ''))
    elif e == 'validar-condiciones':
        if os.getenv('CORTAR'):
            sys.exit(42)
        v = {'movilidad': ''}
    elif e == 'auditoria':
        lugar, entidad, items = json.loads(msg.partition('\\n')[0])
        v = {'identidad': dict(cita=q, sujeto=nombre, nombre=nombre, clase='abbey', naturaleza='objeto físico',
                               existe='sí', mismo='sí', tipo='sí', reparo='', donde='', localidad='no consta', equivale='sí', discrepancias=[])}
        v['identidad'].update(json.loads(os.getenv('IDENTIDAD', '{}')))
        if os.getenv('DUDA_HASTA') and veces <= int(os.getenv('DUDA_HASTA')):
            v['identidad']['mismo'] = 'no consta'
        cierre = 'The doors shut for good in May.'
        uso = dict(hoy=c, estado='cesado', apoyo='', cierre=cierre) if cierre in msg else dict(hoy=c, estado='vigente', apoyo=c, cierre='')
        if os.getenv('MAL_ES'):
            uso = dict(hoy='', estado='no aplica', apoyo='', cierre='')
        nada = dict(hoy='', estado='no aplica', apoyo='', cierre='')
        v['borrador'] = json.loads(os.getenv('BORRADOR', '{"contradicciones": [], "omisiones": []}'))
        v.update({k: dict(reparo_en='', reparo_es='', reparo_utilidad='', uso=uso if k == 'S2' else nada) for k in items})
        if os.getenv('MAL_ES'):
            v['S1'] |= dict(reparo_es='calco', reparo_utilidad=os.getenv('INUTIL', ''))
    else:
        v = {'filtro': {'respuesta': 'es del lugar', 'cita': q},
             'extraccion': {'hechos': [dict(tema='identidad', afirmacion=q, cita=q), dict(tema='uso', afirmacion=c, cita=c)], 'practicos': []},
             'contexto': {k: {'vale': 'si'} for k in ('D1', 'D2')},
             'seleccion': {'clases': {'F1': 'fondo', 'F2': 'motivo'}, 'contradicciones': []},
             'redaccion': {'resumen': [dict(frase=q, hechos=['F1']), dict(frase=c, hechos=['F2'])], 'por_que_ir': []},
             'revision': {'S1': ok, 'S2': ok},
             'traduccion': {'S1': 'La abadía está en Bayside.', 'S2': os.getenv('ACT_ES', 'La abadía acoge conciertos.')},
             'revision-traduccion': {'S1': ok, 'S2': ok}}[e]
    return v, valida(v)
m.pide_json = pedir
sys.modules['modelo'] = m
"""


class Base(unittest.TestCase):
    ids = ("oak",)

    def setUp(self):
        t = TemporaryDirectory()
        self.addCleanup(t.cleanup)
        self.d = Path(t.name)
        self.catalogo = self.d / "entrada"
        self.catalogo.write_text(
            "".join(
                json.dumps(
                    {
                        "id": k,
                        "nombre": k.capitalize() + " Abbey",
                        "tipo": "culture.worship",
                        "pais": "GB",
                        "lat": 0,
                        "lon": 0,
                    }
                )
                + "\n"
                for k in self.ids
            )
        )
        self.bin = self.d / "pirgano"
        self.bin.write_text(PIRGANO)
        self.bin.chmod(0o700)
        (self.d / "sitecustomize.py").write_text(MODELO)

    def lanzar(self, d="lote", *opciones, espera=0, **env):
        r = subprocess.run(
            [
                "bash",
                str(Path(__file__).with_name("fichas.sh")),
                *opciones,
                str(self.catalogo),
                str(self.d / d),
                str(len(self.ids)),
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
            timeout=30,
        )
        self.assertEqual(r.returncode, espera, r.stdout + r.stderr)
        return r

    def salida(self, d="lote"):
        return {
            y["id"]: y
            for y in map(
                json.loads, (self.d / d / "salida.jsonl").read_text().splitlines()
            )
        }

    def pasos(self, paso):
        return (self.d / "pasos").read_text().split("\n").count(paso)


class Ordinario(Base):
    def test_vacio(self):
        self.lanzar(VACIO="1")
        for nombre in ("identidad", "salida"):
            self.assertTrue((self.d / "lote" / f"{nombre}.jsonl").exists(), nombre)

    def test_flujo(self):
        self.lanzar(CORTAR="1", espera=42)
        self.lanzar()
        self.lanzar()
        self.lanzar("limpia", INVERTIR="1")
        for f in ("salida.jsonl", "identidad.jsonl"):
            self.assertEqual(
                (self.d / "lote" / f).read_bytes(), (self.d / "limpia" / f).read_bytes()
            )
        self.assertEqual((self.d / "lote/busquedas").read_text().count("consulta"), 1)
        for paso in ["filtro", "extraccion", "auditoria", "completar"]:
            self.assertEqual(self.pasos(paso + " oak"), 2, paso)
        y = self.salida()["oak"]
        self.assertNotIn("Drivers", y["incluidos"]["C-movilidad"]["en"])
        self.assertEqual(set(y["incluidos"]), {"S1", "S2", "C-movilidad"})

    def test_uso_sin_respaldo(self):
        for k in ("CIERRE", "SIN_FECHA"):
            self.lanzar(k, **{k: "1"})
            pares = self.salida(k)["oak"]["incluidos"]
            self.assertNotIn("S2", pares)
            # Sin fecha de lectura no se conserva ninguna cita.
            self.assertEqual("S1" in pares, k == "CIERRE")

    def test_uso_sin_verbo_conocido(self):
        self.lanzar(
            ACT_EN="Vespers fill {} at dusk.",
            ACT_ES="Las vísperas llenan la abadía al anochecer.",
        )
        self.assertIn("S2", self.salida()["oak"]["incluidos"])

    def test_contradiccion_y_omision(self):
        cierre = "The doors shut for good in May."
        falta = {
            "en": "The abbey is closed.",
            "es": "La abadía está cerrada.",
            "cita": cierre,
        }
        borrador = {
            "contradicciones": [
                {"claves": ["S1", "S2"], "conserva": "S1", "motivo": "cerró"}
            ],
            "omisiones": [],
        }
        self.lanzar("a", BORRADOR=json.dumps(borrador))
        self.assertNotIn("S2", self.salida("a")["oak"]["incluidos"])
        borrador = {"contradicciones": [], "omisiones": [falta]}
        for d, reparo in (("b", ""), ("c", "no lo dice")):
            self.lanzar(d, CIERRE="1", BORRADOR=json.dumps(borrador), REPARO=reparo)
            textos = {x["en"] for x in self.salida(d)["oak"]["incluidos"].values()}
            self.assertEqual("The abbey is closed." in textos, not reparo)
        borrador["omisiones"][0]["cita"] = "It burned down."
        self.lanzar("d", BORRADOR=json.dumps(borrador))
        self.assertEqual(
            set(self.salida("d")["oak"]["incluidos"]), {"S1", "S2", "C-movilidad"}
        )

    def test_traduccion_corregida(self):
        for d, env, ok in (
            ("a", {}, True),
            ("b", {"REPARO": "no es fiel"}, False),
            ("c", {"INUTIL": "publicidad"}, False),
        ):
            self.lanzar(d, MAL_ES="1", **env)
            textos = {x["es"] for x in self.salida(d)["oak"]["incluidos"].values()}
            self.assertEqual("La abadía se halla en Bayside." in textos, ok, d)
            self.assertNotIn("La abadía está en Bayside.", textos)

    def test_empate_entre_avisos(self):
        for d, invertir in (("lote", ""), ("otro", "1")):
            self.lanzar(d, EMPATE="1", INVERTIR=invertir)
            y = self.salida(d)["oak"]
            self.assertEqual(set(y["incluidos"]), {"S1", "S2"})
            self.assertEqual(y["condiciones_pendientes"][0]["clase"], "movilidad")

    def test_medianoche(self):
        """Fuentes leídas ayer a las 23:59, corte y reanudación hoy."""
        ayer = datetime.now(timezone.utc) - timedelta(days=1)
        ayer = ayer.replace(hour=23, minute=59).isoformat()
        self.lanzar(LEIDA=ayer, CORTAR="1", espera=42)
        self.assertEqual((self.d / "lote/dia").read_text().strip(), ayer[:10])
        self.lanzar()
        self.lanzar()
        self.assertEqual(self.pasos("auditoria oak"), 1)
        self.assertEqual(
            set(self.salida()["oak"]["incluidos"]), {"S1", "S2", "C-movilidad"}
        )


class IdentidadFalsa(Base):
    def test_identidad_falsa(self):
        obra = "{} is a novel about an abbey in Bayside."
        for j, (env, ok) in enumerate(
            [
                ({}, True),
                ({"PRIMERA": obra, "IDENTIDAD": {"naturaleza": "obra"}}, False),
                ({"IDENTIDAD": {"tipo": "no"}}, True),
                ({"DESCRIPCION": "railway accident"}, False),
                ({"IDENTIDAD": {"existe": "no"}}, False),
                ({"IDENTIDAD": {"mismo": "no consta"}}, False),
                ({"IDENTIDAD": {"cita": "Oak Abbey is an abbey in Kent."}}, False),
                ({"IDENTIDAD": {"clase": "cathedral"}}, False),
                ({"IDENTIDAD": {"nombre": "Bayside"}}, False),
            ]
        ):
            env = {
                k: v if isinstance(v, str) else json.dumps(v) for k, v in env.items()
            }
            self.lanzar(str(j), **env)
            y = self.salida(str(j))["oak"]
            self.assertEqual(y["estado"], "con borrador" if ok else "dudoso", env)
            self.assertEqual(bool(y["incluidos"]), ok)
            self.assertEqual(bool(y["aviso_tipo"]), "tipo" in env.get("IDENTIDAD", ""))


class ArticuloPropio(Base):
    def test_llega_al_borrador(self):
        """El artículo de la entidad la llama de otra forma y el lugar no se pierde en ningún paso."""
        otro = "Priory of the Vale"
        env = {
            "PRIMERA": otro + " is an abbey in Bayside.",
            "IDENTIDAD": json.dumps({"nombre": otro, "sujeto": otro, "equivale": "no"}),
        }
        self.lanzar("con", ARTICULO="1", **env)
        self.assertIn("S1", self.salida("con")["oak"]["incluidos"])
        self.lanzar("sin", **env)
        self.assertEqual(self.salida("sin")["oak"]["estado"], "dudoso")


class Pendientes(Base):
    ids = ("oak", "elm")

    def test_control_invalido(self):
        for modo in ("INVALIDA", "CALLA"):
            self.lanzar(modo, **{modo: "auditoria elm"}, espera=75)
            y = self.salida(modo)
            self.assertTrue(y["oak"]["incluidos"])
            self.assertFalse(y["elm"]["incluidos"])
            self.assertEqual(y["elm"]["estado"], "dudoso")
            self.assertTrue(y["elm"]["reintentar"])
            antes = self.pasos("auditoria oak")
            self.lanzar(modo)
            self.assertEqual(self.salida(modo)["elm"]["estado"], "con borrador")
            self.assertEqual(self.pasos("auditoria oak"), antes)

    def test_borrador_pendiente(self):
        self.lanzar(INVALIDA="extraccion elm", espera=75)
        y = self.salida()
        self.assertTrue(y["oak"]["incluidos"])
        self.assertFalse(y["elm"]["incluidos"])
        self.lanzar()
        self.assertTrue(self.salida()["elm"]["incluidos"])
        self.assertEqual(self.pasos("extraccion oak"), 1)

    def test_complemento_pendiente(self):
        for modo in ("INVALIDA", "CALLA"):
            self.lanzar(modo, **{modo: "completar elm"}, espera=75)
            y = self.salida(modo)
            self.assertIn("C-movilidad", y["oak"]["incluidos"])
            self.assertEqual(set(y["elm"]["incluidos"]), {"S1", "S2"})
            self.assertTrue(y["elm"]["complemento_pendiente"])
            self.lanzar(modo)
            self.assertIn("C-movilidad", self.salida(modo)["elm"]["incluidos"])


class Reintento(Base):
    def test_reintentar_una_duda(self):
        self.lanzar(DUDA_HASTA="1")
        self.assertEqual(self.salida()["oak"]["estado"], "dudoso")
        self.lanzar()  # Repetir sin más conserva la duda y no gasta llamadas.
        self.assertEqual(self.salida()["oak"]["estado"], "dudoso")
        self.assertEqual(self.pasos("auditoria oak"), 1)
        # Una favorable y otra no: sigue en duda.
        self.lanzar("lote", "--reintentar", DUDA_HASTA="2")
        self.assertEqual(self.salida()["oak"]["estado"], "dudoso")
        self.assertEqual(self.pasos("auditoria oak"), 3)
        self.lanzar("lote", "--reintentar")
        y = self.salida()["oak"]
        self.assertEqual(y["estado"], "con borrador")
        self.assertEqual(set(y["incluidos"]), {"S1", "S2", "C-movilidad"})
        self.assertEqual(self.pasos("filtro oak"), 1)
        self.assertEqual((self.d / "lote/busquedas").read_text().count("consulta"), 1)
        guardado = json.loads((self.d / "lote/auditoria/oak.json").read_text())
        self.assertEqual(len(guardado["anteriores"]), 2)
        self.lanzar("lote", "--reintentar")
        self.assertEqual(self.pasos("auditoria oak"), 5)
