import unittest

from auditoria import aplicar_arreglo, corregible


class Arreglo(unittest.TestCase):
    def setUp(self):
        self.item = {"cita": "Open 10-18.", "valor": "10-18", "condiciones": []}
        self.x = {
            "requisitos": "falta el último acceso",
            "aviso_en": "",
            "aviso_es": "",
        }
        self.z = {
            "en": "Open 10-18, last entry 17.",
            "es": "Abre 10-18, último acceso 17.",
            "citas": ["Last entry 17."],
        }

    def test_se_anade_la_condicion(self):
        ok = aplicar_arreglo(
            "P1", self.z, self.item, self.x, ["Open 10-18.\nLast entry 17."]
        )
        self.assertTrue(ok)
        self.assertEqual(self.x["requisitos"], "")
        self.assertEqual(self.item["condiciones"][0]["cita"], "Last entry 17.")

    def test_no_se_inventa(self):
        self.assertFalse(
            aplicar_arreglo("P1", self.z, self.item, self.x, ["Open 10-18."])
        )
        z = self.z | {"citas": []}
        self.assertFalse(
            aplicar_arreglo("P1", z, self.item, self.x, ["Last entry 17."])
        )
        self.assertFalse(
            aplicar_arreglo("P1", z | {"en": "", "es": ""}, self.item, self.x, [])
        )

    def test_otro_idioma(self):
        s = ["El lago es redondo.", "El lago es redondo.", ["Es redondo."]]
        x = {"reparo_en": "está en español", "reparo_es": ""}
        self.assertTrue(corregible(["reparo_en: está en español"], x))
        z = {"en": "The lake is round.", "es": "El lago es redondo.", "citas": []}
        self.assertTrue(aplicar_arreglo("S1", z, s, x, ["Es redondo."]))
        self.assertEqual((s[0], x["reparo_en"]), ("The lake is round.", ""))

    def test_lo_quitado_no_vuelve(self):
        s = ["Its sand is fine.", "Su arena es fina.", ["Sand."], ["five kilometres"]]
        z = {
            "en": "It is five kilometres long.",
            "es": "Mide cinco kilómetros.",
            "citas": [],
        }
        self.assertFalse(aplicar_arreglo("S1", z, s, {}, []))

    def test_lo_que_no_se_corrige(self):
        for m in ("fuente: otra sede", "vigencia: 2019", "uso actual sin confirmar"):
            self.assertFalse(corregible([m], {}), m)


if __name__ == "__main__":
    unittest.main()
