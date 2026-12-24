import unittest

from afirmaciones import revisar_par
from contraste import restricciones


class Actividad(unittest.TestCase):
    def test_historia_sin_presuponer_uso(self):
        for en, es in [
            (
                "The former church was built in 1500.",
                "La antigua iglesia se construyó en 1500.",
            ),
            (
                "The hall hosted concerts until 1950.",
                "La sala acogió conciertos hasta 1950.",
            ),
            (
                "The building was used as a museum until 2000.",
                "El edificio se usó como museo hasta 2000.",
            ),
            ("The building has a bell tower.", "El edificio tiene un campanario."),
        ]:
            self.assertFalse(restricciones(en, es, en))
            self.assertFalse(revisar_par({"en": en, "es": es, "citas": [en]}))

    def test_actividad_sin_prueba_vigente(self):
        for en, es in [
            ("The church still holds weekly services.", "El edificio data de 1600."),
            ("The museum is housed here.", "El edificio funciona como museo."),
            ("The church remains active.", "La iglesia sigue en activo."),
            ("Mass is celebrated here.", "Se celebran misas."),
            ("It is still used for worship.", "Sigue abierta al culto."),
            ("The theatre hosts concerts.", "El teatro acoge conciertos."),
            ("The abbey is a place of worship.", "La abadía es un lugar de culto."),
        ]:
            for cita in [
                en,
                "The building was deconsecrated in 1960.",
                "A nearby chapel holds services.",
            ]:
                self.assertTrue(restricciones(en, es, cita))
                self.assertTrue(revisar_par({"en": en, "es": es, "citas": [cita]}))

    def test_fuente_del_mismo_lugar(self):
        for en, es in [
            ("Elm Abbey holds daily Mass.", "La abadía Elm celebra misas diarias."),
            ("Elm Abbey hosts concerts.", "La abadía Elm acoge conciertos."),
            ("Elm Abbey is open for worship.", "La abadía Elm está abierta al culto."),
            ("Elm Abbey offers guided tours.", "La abadía Elm ofrece visitas guiadas."),
        ]:
            p = {
                "actual": True,
                "fecha": "2030-07-01",
                "url": "https://example.org",
                "lineas": {"a:1": en},
            }
            ctx = {"nombre": "Elm Abbey", "hoy": p["fecha"], "paginas": {"a": p}}
            par = {"es": es, "en": en, "citas": [en]}
            self.assertFalse(revisar_par(par, **ctx))
            self.assertFalse(restricciones(en, es, en, citas=[en], **ctx))
            for cambio in (
                {"nombre": "Oak Abbey"},
                {"hoy": "2030-07-02"},
                {"paginas": {"a": p | {"actual": False}}},
                {
                    "paginas": {
                        "a": p
                        | {
                            "lineas": {
                                "a:1": en,
                                "a:2": "Elm Abbey closed permanently.",
                            }
                        }
                    }
                },
            ):
                self.assertTrue(revisar_par(par, **(ctx | cambio)))

    def test_lista_de_otra_sede(self):
        q = "Guided tours every Sunday"
        par = {
            "es": "Ofrece visitas guiadas los domingos.",
            "en": "It offers guided tours every Sunday.",
            "citas": [q],
        }
        p = {
            "actual": True,
            "fecha": "2030-07-01",
            "nombre": "Elm Abbey",
            "url": "https://example.org",
            "lineas": {"a:1": q},
        }
        ctx = {"hoy": p["fecha"], "paginas": {"a": p}}
        self.assertTrue(revisar_par(par, nombre="Oak Abbey", **ctx))
        self.assertFalse(revisar_par(par, nombre="Elm Abbey", **ctx))

    def test_encabezado_y_fecha(self):
        from actividad import actividad, contexto_fuentes

        texto = "# Elm Abbey\n\nWe host concerts."
        pagina = {
            "n": 1,
            "url": "https://example.org",
            "leida": "2030-07-01",
            "fuente": "official",
        }
        for s, pg, ok in [
            (texto, pagina, True),
            (texto.replace("Elm", "Oak"), pagina, False),
            (texto, pagina | {"leida": None}, False),
            (texto + "\nElm Abbey stopped holding concerts.", pagina, False),
        ]:
            ctx = contexto_fuentes({"name": "Elm Abbey"}, [(pg, s)], "2030-07-01")
            self.assertEqual(
                not actividad(
                    "Elm Abbey hosts concerts.",
                    "La abadía Elm acoge conciertos.",
                    citas=["We host concerts."],
                    **ctx,
                ),
                ok,
            )
