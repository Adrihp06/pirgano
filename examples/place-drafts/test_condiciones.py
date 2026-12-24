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
