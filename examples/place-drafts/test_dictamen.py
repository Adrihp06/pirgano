import unittest

from dictamen import actividad, conocidos, contexto_fuentes, prueba


class Identidad(unittest.TestCase):
    """El código no decide qué es el sujeto. Comprueba las palabras en que se apoya."""

    def setUp(self):
        self.lugar = {"name": "River Castle", "type": "attraction.castle"}
        self.q = "Los Vale lo levantaron en 1312 como fortaleza sobre el río."
        self.t = "El castillo del Río domina Valle.\n" + self.q
        self.ident = {
            "wikidata": "Q1",
            "label": "River Castle",
            "wikipedia": {
                "es": "https://es.wikipedia.org/wiki/Castillo_del_R%C3%ADo_(Valle)"
            },
        }
        self.v = {
            "cita": self.q,
            "sujeto": "lo",
            "nombre": "castillo del Río",
            "clase": "fortaleza",
            "naturaleza": "objeto físico",
            "existe": "sí",
            "mismo": "sí",
            "tipo": "sí",
            "reparo": "",
        }

    def test_pronombre_y_verbo_cualquiera(self):
        registro = {}
        self.assertEqual(
            prueba(self.lugar, self.ident, self.v, ["Otra", self.t], registro=registro),
            "",
        )
        self.assertEqual((registro["indice"], registro["linea"]), (1, 2))
        self.assertEqual(
            prueba(self.lugar, self.ident, self.v | {"sujeto": ""}, [self.t]), ""
        )

    def test_dudas(self):
        for cambio in (
            {"cita": "Una fortaleza sobre el río que lo ocupa todo."},
            {"sujeto": "los condes"},
            {"clase": "castillo medieval"},
            {"nombre": "Castillo del Monte"},
            {"nombre": ""},
            {"naturaleza": "obra"},
            {"naturaleza": "no consta"},
            {"existe": "no"},
            {"existe": "si"},
            {"mismo": "no consta"},
            {"tipo": "no"},
            {"reparo": "Podría ser el de otra localidad."},
        ):
            self.assertTrue(
                prueba(self.lugar, self.ident, self.v | cambio, [self.t]), cambio
            )
        for v in (None, {}, "sí", self.v | {"otro": ""}):
            self.assertTrue(prueba(self.lugar, self.ident, v, [self.t]))
        self.assertTrue(prueba(self.lugar, self.ident, self.v, []))

    def test_nombre_en_otra_pagina_no_basta(self):
        textos = [self.q, "El castillo del Río domina Valle."]
        self.assertTrue(prueba(self.lugar, self.ident, self.v, textos))
        self.assertFalse(
            prueba(
                self.lugar,
                self.ident,
                self.v,
                textos,
                titulos=["Castillo del Río", ""],
            )
        )

    def test_nombres(self):
        self.assertEqual(
            conocidos(self.lugar | {"aliases": {"es": ["Río", "Vale"]}}, self.ident),
            ["River Castle", "Río", "Vale", "Castillo del Río"],
        )


class Actividad(unittest.TestCase):
    def setUp(self):
        self.lugar = {"name": "Elm Abbey"}
        self.pagina = {
            "n": 1,
            "url": "https://example.org",
            "titulo": "Welcome",
            "fuente": "official",
            "leida": "2030-07-01T23:58:00Z",
        }
        self.texto = "# Elm Abbey\nVespers fill the nave at dusk."
        self.uso = {
            "estado": "vigente",
            "apoyo": "Vespers fill the nave at dusk.",
            "cierre": "",
        }

    def juzga(self, uso=None, texto=None, dia="2030-07-01", **pagina):
        ctx = contexto_fuentes(
            self.lugar, [(self.pagina | pagina, texto or self.texto)], dia
        )
        return actividad(uso or self.uso, ctx, dia)

    def test_vigente(self):
        self.assertEqual(self.juzga(), "")
        self.assertEqual(self.juzga(dia="2030-07-02"), "")

    def test_no_aplica(self):
        uso = {"estado": "no aplica", "apoyo": "", "cierre": ""}
        self.assertEqual(self.juzga(uso, fuente="wikipedia"), "")

    def test_dudas(self):
        for uso in (
            {"estado": "cesado"},
            {"estado": "no consta"},
            {"estado": "activo"},
            {"cierre": "The abbey is shut."},
            {"apoyo": "Vespers are sung daily."},
            {"apoyo": ""},
        ):
            self.assertTrue(self.juzga(self.uso | uso), uso)
        self.assertTrue(actividad(None, {}, "2030-07-01"))

    def test_pagina_que_no_acredita(self):
        for cambio in (
            {"dia": "2030-07-03"},
            {"leida": None},
            {"fuente": "wikipedia"},
            {"fuente": "unproven"},
            {"nombra_el_lugar": False},
            {"varios_lugares": True},
            {"cortada": True},
            {"texto": self.texto.replace("Elm", "Oak")},
        ):
            self.assertTrue(self.juzga(**cambio), cambio)
