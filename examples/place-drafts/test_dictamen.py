import unittest

from dictamen import actividad, aviso_tipo, conocidos, contexto_fuentes, prueba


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
            "discrepancias": "",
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
            {"reparo": "Podría ser el de otra localidad."},
        ):
            self.assertTrue(
                prueba(self.lugar, self.ident, self.v | cambio, [self.t]), cambio
            )
        for v in (None, {}, "sí", self.v | {"otro": ""}):
            self.assertTrue(prueba(self.lugar, self.ident, v, [self.t]))
        self.assertTrue(prueba(self.lugar, self.ident, self.v, []))

    def test_articulo_de_la_entidad(self):
        """El artículo asignado a la entidad puede llamarla de otra forma."""
        url = self.ident["wikipedia"]["es"]
        v = self.v | {"nombre": "Fuerte de los Vale", "cita": self.q}
        textos = [self.q + "\nEs el Fuerte de los Vale."]
        for u, ok in ((url, True), ("https://example.org/", False)):
            r = prueba(self.lugar, self.ident, v, textos, titulos=["Fuerte"], urls=[u])
            self.assertEqual(not r, ok, u)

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
        for titulo, ok in (("Visita - Castillo Río", True), ("Hotel Sol", False)):
            r = prueba(self.lugar, self.ident, self.v, textos, titulos=[titulo, "Otra"])
            self.assertEqual(not r, ok, titulo)

    def test_el_tipo_avisa_pero_no_bloquea(self):
        v = self.v | {"tipo": "no", "discrepancias": "Dos fechas."}
        for km, ok in ((0.2, True), (3, False), (None, False)):
            i = self.ident | {"distance_km": km}
            self.assertEqual(prueba(self.lugar, i, v, [self.t]) == "", ok)
        self.assertIn("fortaleza", aviso_tipo(self.lugar, v))
        self.assertEqual(aviso_tipo(self.lugar, self.v), "")
        self.assertTrue(
            prueba(
                self.lugar,
                self.ident | {"distance_km": 0},
                v | {"mismo": "no"},
                [self.t],
            )
        )

    def test_sigla(self):
        v = self.v | {"nombre": "l'CR"}
        t = self.t + "\nVen a l'CR en mayo."
        self.assertTrue(prueba({"name": "Otro"}, {}, v, [t]))
        self.assertEqual(prueba(self.lugar, self.ident, v, [t]), "")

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
            "hoy": "Vespers fill the nave",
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
        uso = {"hoy": "", "estado": "no aplica", "apoyo": "", "cierre": ""}
        self.assertEqual(self.juzga(uso, fuente="wikipedia"), "")

    def test_varios_lugares_con_su_nombre(self):
        self.assertEqual(self.juzga(varios_lugares=True, titulo="Elm Abbey, hours"), "")

    def test_cierre_anunciado(self):
        uso = {
            "hoy": "is closed",
            "estado": "cierre anunciado",
            "apoyo": "Shut since 2020.",
            "cierre": "",
        }
        texto = self.texto + "\nShut since 2020."
        self.assertEqual(self.juzga(uso, texto, fuente="wikipedia"), "")
        self.assertTrue(self.juzga(uso, fuente="wikipedia"))

    def test_dudas(self):
        for uso in (
            {"estado": "cesado"},
            {"estado": "no consta"},
            {"estado": "activo"},
            {"estado": "no aplica"},
            {"hoy": ""},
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
            {"varios_lugares": True, "titulo": "Our network"},
            {"cortada": True},
            {"texto": self.texto.replace("Elm", "Oak")},
        ):
            self.assertTrue(self.juzga(**cambio), cambio)
