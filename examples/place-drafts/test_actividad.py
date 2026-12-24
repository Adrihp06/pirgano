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
