import unittest

from alcance import vinculo
from contraste import comprobar_par, comprobar_registro, restricciones

BASE = {
    "id": "a",
    "tipo": "museo",
    "identidad": "q",
    "estado": "con borrador",
    "nombre": "Museo de prueba",
}


BASE["vinculo"] = vinculo(BASE)


class TestContraste(unittest.TestCase):
    def test_dias(self):
        q = "5 pomeriggio e 6 maggio"
        en = "Afternoon of 5 May and all day on 6 May"
        es = "La tarde del 5 de mayo y todo el día 6 de mayo"
        self.assertFalse(restricciones(en, es, q))
        self.assertTrue(restricciones("Afternoon of 5 and 6 May", es, q))
        self.assertTrue(restricciones(en, "La tarde del 5 y 6 de mayo", q))
        self.assertTrue(restricciones(en, "La tarde del 6 y todo el día 5", q))

    def test_sendero(self):
        q = "Trail not cleared or gritted. Appropriate footwear. At your own risk."
        en = "Trail not cleared or gritted. Appropriate footwear. At your own risk."
        es = "El sendero no se limpia ni se trata. Calzado adecuado. Bajo su propia responsabilidad."
        self.assertFalse(restricciones(en, es, q))
        for part in ["not cleared", "gritted", "Appropriate footwear", "own risk"]:
            self.assertTrue(restricciones(en.replace(part, ""), es, q))
        for part in [
            "no se limpia",
            "se trata",
            "Calzado adecuado",
            "propia responsabilidad",
        ]:
            self.assertTrue(restricciones(en, es.replace(part, ""), q))

    def test_registro(self):
        comprobar_registro(["S1"], ["S2"])
        with self.assertRaises(ValueError):
            comprobar_registro(["S1"], {"S1": "retirado"})

    def test_cita(self):
        p = {
            "a": {
                "lineas": {"a:1": "Closed 3 May"},
                "fecha": "2030-01-01",
                "actual": True,
            }
        }
        x = {
            "bloque": "aviso",
            "pruebas": ["a:1"],
            "es": "Cerrado el 3 de mayo",
            "en": "Closed 3 May",
        }
        self.assertFalse(comprobar_par(x, p, "2030-01-01"))
        self.assertTrue(comprobar_par(x, p, "2030-01-03"))
        self.assertTrue(comprobar_par(x | {"pruebas": ["a:2"]}, p, "2030-01-01"))


class TestSalida(unittest.TestCase):
    def test_sin_resurreccion(self):
        from contraste import aplicar

        entrada = {
            **BASE,
            "items": {
                "S1": ["Se fundó en 1800", "Founded in 1800", ["1800"]],
                "S2": ["Funciona como escuela", "It operates as a school", ["school"]],
            },
            "paginas": {},
        }
        propuesta = {
            "quitar": {"S2": "sin confirmar"},
            "agregar": [],
            "duda": "",
            "pendiente": "",
        }
        r = aplicar(entrada, propuesta, "2030-01-01")
        self.assertEqual(list(r["incluidos"]), ["S1"])
        self.assertEqual(list(r["descartes"]), ["S2"])
        propuesta["quitar"]["S1"] = "sin respaldo"
        self.assertFalse(aplicar(entrada, propuesta, "2030-01-01")["incluidos"])

    def test_control_final(self):
        from contraste import cerrar

        r = {
            **BASE,
            "incluidos": {
                "N1": {"es": "Cierre", "en": "Closed"},
                "P1": {"es": "Abierto", "en": "Open"},
            },
            "descartes": {},
        }
        with self.assertRaises(ValueError):
            cerrar(r, {"P1": ""})
        self.assertFalse(cerrar(r, {"N1": "mal traducido", "P1": ""})["incluidos"])

    def test_revision_entera(self):
        from pathlib import Path
        from tempfile import TemporaryDirectory
        from unittest.mock import Mock

        from revisar_pares import revisar

        a = {
            **BASE,
            "nombre": "Museo de prueba",
            "tipo": "museo",
            "items": {"S1": ["Texto", "Text", ["Text"]]},
            "paginas": {},
        }
        respuestas = iter(
            [
                {"quitar": {}, "agregar": [], "duda": "", "pendiente": ""},
                {
                    "S1": {
                        "reparo": "sin prueba",
                        "uso": {
                            "hoy": "",
                            "estado": "no aplica",
                            "apoyo": "",
                            "cierre": "",
                        },
                    }
                },
            ]
        )

        def modelo(prompt, msg, nivel, etapa, idx, valida):
            x = next(respuestas)
            return x, valida(x)

        with TemporaryDirectory() as carpeta:
            out = revisar(a, "2030-01-01", Mock(side_effect=modelo), Path(carpeta))
            self.assertFalse(out["incluidos"])
            self.assertIn("S1", out["descartes"])
