import json
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

from alcance import vinculo
from reproducir import ejecutar
from revisar_pares import revisar


class Reproduccion(unittest.TestCase):
    def setUp(self):
        b = {
            "id": "obj",
            "tipo": "culture.worship",
            "nombre": "Elm Abbey",
            "identidad": "q",
            "alcance": "",
            "estado": "con borrador",
            "descartes": {},
            "incluidos": {
                "S1": {
                    "es": "Dato",
                    "en": "Fact",
                    "citas": [],
                    "uso": {
                        "hoy": "",
                        "estado": "no aplica",
                        "apoyo": "",
                        "cierre": "",
                    },
                }
            },
        }
        b["vinculo"] = vinculo(b)
        q = "Elm Abbey is an abbey in Bayside."
        self.f = {
            "base": b,
            "previo": b,
            "lugar": {"id": "obj", "name": "Elm Abbey", "type": "culture.worship"},
            "identidad": {"wikidata": "q"},
            "textos": [q],
            "dictamen": {
                "cita": q,
                "sujeto": "Elm Abbey",
                "nombre": "Elm Abbey",
                "clase": "abbey",
                "naturaleza": "objeto físico",
                "existe": "sí",
                "mismo": "sí",
                "tipo": "sí",
                "reparo": "",
                "donde": "",
                "localidad": "no consta",
                "equivale": "sí",
                "discrepancias": [],
            },
            "paginas": {},
            "opciones": [],
        }
        self.hoy = "2030-07-01"

    def test_interrupcion(self):
        def parar(*args):
            raise InterruptedError

        with TemporaryDirectory() as carpeta:
            d = Path(carpeta)
            with self.assertRaises(InterruptedError):
                ejecutar([self.f], d, self.hoy, parar)
            cache = d / "identidad/1.json"
            antes = cache.stat().st_mtime_ns
            resultado = ejecutar([self.f], d, self.hoy)
            self.assertTrue(resultado[0]["incluidos"])
            self.assertEqual(cache.stat().st_mtime_ns, antes)
            self.assertEqual(ejecutar([self.f], d, self.hoy, parar), resultado)
            with self.assertRaises(ValueError):
                ejecutar(
                    [
                        self.f
                        | {"previo": resultado[0] | {"condiciones_pendientes": []}}
                    ],
                    d,
                    self.hoy,
                )
            with self.assertRaises(ValueError):
                ejecutar([self.f], d, "2030-07-02")
            self.assertEqual(ejecutar([self.f], d, self.hoy), resultado)

    def test_actividad_en_flujo(self):
        for en, es in [
            ("Elm Abbey holds daily Mass.", "La abadía Elm celebra misas diarias."),
            ("Elm Abbey hosts concerts.", "La abadía Elm acoge conciertos."),
            ("Elm Abbey is open for worship.", "La abadía Elm está abierta al culto."),
            ("Elm Abbey offers guided tours.", "La abadía Elm ofrece visitas guiadas."),
        ]:
            for cierre in (False, True):
                page = {
                    "actual": True,
                    "fecha": self.hoy,
                    "url": "https://example.org",
                    "lineas": {
                        "a:1": en,
                        "a:2": "Elm Abbey closed permanently."
                        if cierre
                        else "The roof is red.",
                    },
                }
                a = self.f["base"] | {
                    "items": {"S1": [es, en, [en]]},
                    "paginas": {"a": page},
                }

                def pedir(
                    prompt, data, nivel, nombre, carpeta, valida, en=en, cierre=cierre
                ):
                    uso = {"hoy": en, "estado": "vigente", "apoyo": en, "cierre": ""}
                    if cierre:
                        uso["cierre"] = "Elm Abbey closed permanently."
                    v = (
                        {"quitar": {}, "agregar": [], "duda": "", "pendiente": ""}
                        if nombre == "contraste"
                        else {"S1": {"reparo": "", "uso": uso}}
                    )
                    return v, valida(v)

                with TemporaryDirectory() as carpeta:
                    out = revisar(a, self.hoy, pedir, Path(carpeta))
                    self.assertEqual(bool(out["incluidos"]), not cierre, (en, out))

    def test_renovar_solo_lo_que_cambia(self):
        otra = json.loads(json.dumps(self.f))
        for x in (otra["base"], otra["previo"], otra["lugar"]):
            x["id"] = "otra"
        otra["base"]["vinculo"] = otra["previo"]["vinculo"] = vinculo(otra["base"])
        with TemporaryDirectory() as carpeta:
            d = Path(carpeta)
            ejecutar([self.f, otra], d, self.hoy)
            antes = (d / "salida/1.json").stat().st_mtime_ns
            otra["dictamen"]["mismo"] = "no"
            with self.assertRaises(ValueError):
                ejecutar([self.f, otra], d, self.hoy)
            r = ejecutar([self.f, otra], d, self.hoy, renovar=True)
            self.assertTrue(r[0]["incluidos"])
            self.assertFalse(r[1]["incluidos"])
            self.assertEqual((d / "salida/1.json").stat().st_mtime_ns, antes)

    def test_salida_no_es_estado(self):
        previo = self.f["base"] | {"incluidos": {"C": {"en": "Extra", "es": "Extra"}}}
        with TemporaryDirectory() as carpeta:
            with self.assertRaises(ValueError):
                ejecutar([self.f | {"previo": previo}], carpeta, self.hoy)
            self.assertFalse(list(Path(carpeta).iterdir()))
