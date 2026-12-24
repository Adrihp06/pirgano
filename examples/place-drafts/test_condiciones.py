import unittest

from condiciones import detectar, vigilar


class Condiciones(unittest.TestCase):
    def setUp(self):
        self.url = "https://example.org/admission"
        self.header = "## Gratuité (sur présentation d’un justificatif)"
        self.group = "* Pour les enfants de - 6 ans"
        self.lines = (
            ["Gratuit moins de 6 ans"] + [""] * 31 + [self.header, "", self.group]
        )
        self.par = {
            "es": "Gratis para menores de 6 años.",
            "en": "Free for children under 6.",
            "url": self.url,
            "citas": [self.lines[0]],
        }

    def paginas(self, lines):
        return {
            "a": {
                "actual": True,
                "url": self.url,
                "lineas": {f"a:{k}": s for k, s in enumerate(lines)},
            }
        }

    def filtra(self, x, lines=None):
        out = vigilar({"incluidos": {"P": x}}, self.paginas(lines or self.lines))
        return out["incluidos"]

    def test_lista_distante(self):
        self.assertFalse(self.filtra(self.par))
        completo = self.par | {
            "es": "Gratis para menores de 6 con justificante.",
            "en": "Free for children under 6 with proof.",
            "citas": self.lines[::32] + [self.group],
        }
        self.assertTrue(self.filtra(completo))
        for cambio in (
            {"en": self.par["en"]},
            {"es": self.par["es"]},
            {"citas": [self.header]},
            {"citas": [self.group]},
            {"url": self.url + "/other"},
            {"en": "Free under 6 without proof."},
        ):
            self.assertFalse(self.filtra(completo | cambio))
        self.assertTrue(
            self.filtra(self.par | {"es": "Gratis con abono.", "en": "Free with pass."})
        )

    def test_recorrido(self):
        aviso = "The route is not suitable for visitors with limited mobility."
        lines = ["## Parking", aviso, "The path crosses a bridge."]
        x = {
            "url": self.url,
            "es": "Recorrido desde la entrada.",
            "en": "Path from the gate.",
            "citas": [aviso],
        }
        self.assertFalse(self.filtra(x, lines))
        x.update(es="Recorrido no apto para movilidad reducida.", en=aviso)
        self.assertTrue(self.filtra(x, lines))
        self.assertFalse(
            self.filtra(
                x | {"en": "Suitable for visitors with limited mobility."}, lines
            )
        )

    def test_sujetos(self):
        lines = [
            "Closed on 1 January",
            "## Boat",
            "Unavailable until further notice",
            "Tickets are personalised",
            "Private property",
        ]
        self.assertEqual(
            {h["clase"] for h in detectar(self.paginas(lines))},
            {"cierres", "suspendido", "nominativa", "privada"},
        )
        for es, en in [
            ("Acceso libre", "Free access"),
            ("Comprar entradas", "Buy tickets"),
            ("Abre a diario", "Open daily"),
            ("Incluye la visita", "Includes a visit"),
        ]:
            self.assertFalse(self.filtra(self.par | {"es": es, "en": en}, lines))
        self.assertTrue(
            self.filtra(
                self.par
                | {
                    "es": "El museo tiene dos plantas.",
                    "en": "The museum has two floors.",
                },
                lines,
            )
        )

    def test_suspension_con_sujeto(self):
        lines = ["## Lake ferry", "Unavailable until further notice"]
        par = {
            "es": "Incluye la visita. El ferry no está disponible.",
            "en": "Includes a visit. The ferry is unavailable.",
            "url": self.url,
            "citas": lines[1:],
        }
        self.assertFalse(self.filtra(par, lines))
        self.assertTrue(self.filtra(par | {"citas": lines}, lines))

    def test_documento(self):
        lines = ["Tickets are personalised. Bring valid ID."]
        x = {
            "es": "Entradas nominativas.",
            "en": "Named tickets.",
            "url": self.url,
            "citas": lines,
        }
        self.assertFalse(self.filtra(x, lines))
        self.assertTrue(
            self.filtra(
                x
                | {
                    "es": "Entradas nominativas. Traiga documento de identidad válido.",
                    "en": lines[0],
                },
                lines,
            )
        )

    def test_completar_sin_otra_seccion(self):
        from alcance import vinculo
        from contraste import completar_aviso

        base = {
            "id": "obj",
            "tipo": "attraction.castle",
            "identidad": "q",
            "nombre": "Oak Castle",
            "estado": "con borrador",
            "incluidos": {"S": {"es": "Histórico", "en": "Historic"}},
            "descartes": {},
        }
        base["vinculo"] = vinculo(base)
        lines = [
            "The route is not suitable for visitors with limited mobility.",
            "### Approach",
            "A bridge with steps.",
            "### Shop",
            "Entry to the shop is up steps.",
        ]
        p = self.paginas(lines)
        p["a"]["fecha"] = "2030-01-01"
        h = detectar(p)[0]
        par = {
            "es": "Ruta no apta para movilidad reducida. Puente con escalones.",
            "en": "Route not suitable for visitors with limited mobility. Bridge with steps.",
            "pruebas": ["a:0", "a:2"],
        }

        def run(x, control=""):
            return completar_aviso(
                base, p, "2030-01-01", h, x, {"movilidad": control}, "C"
            )["incluidos"]

        self.assertIn("C", run(par))
        self.assertNotIn("C", run(par | {"pruebas": ["a:0"]}))
        self.assertNotIn("C", run(par, "duda"))

    def test_revision_completa(self):
        import tempfile
        from pathlib import Path

        from alcance import vinculo
        from revisar_pares import revisar

        pages = self.paginas(self.lines)
        pages["a"]["fecha"] = "2030-01-01"
        a = {
            "id": "obj",
            "tipo": "attraction.castle",
            "identidad": "q",
            "nombre": "Oak Castle",
            "estado": "con borrador",
            "alcance": "",
            "paginas": pages,
            "items": {
                "S1": ["Torre.", "Tower.", ["Tower."]],
                "P1": [self.par["es"], self.par["en"], self.par["citas"]],
            },
        }
        a["vinculo"] = vinculo(a)
        respuestas = {
            "contraste": {"quitar": {}, "agregar": [], "duda": "", "pendiente": ""},
            "contraste-final": {
                k: {
                    "reparo": "",
                    "uso": {
                        "hoy": "",
                        "estado": "no aplica",
                        "apoyo": "",
                        "cierre": "",
                    },
                }
                for k in ("S1", "P1")
            },
            "completar": {
                "es": "Gratis para menores de 6 con justificante.",
                "en": "Free for children under 6 with proof.",
                "pruebas": ["a:0", "a:32", "a:34"],
            },
            "validar-condiciones": {"justificante": ""},
        }

        def pedir(prompt, data, nivel, nombre, carpeta, valida):
            v = respuestas[nombre]
            return v, valida(v)

        with tempfile.TemporaryDirectory() as carpeta:
            out = revisar(a, "2030-01-01", pedir, Path(carpeta))
            self.assertEqual(set(out["incluidos"]), {"S1", "C-justificante"})
            self.assertIn("P1", out["descartes"])
