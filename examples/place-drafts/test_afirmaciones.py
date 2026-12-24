import unittest

from afirmaciones import filtrar, revisar_par


def par(es, en, q="evidence"):
    return {"es": es, "en": en, "citas": [q]}


class Afirmaciones(unittest.TestCase):
    def test_bilingue(self):
        for es, en, q in [
            ("Se puede vadear el arroyo", "The stream can be forded", ""),
            (
                "Su última erupción fue en 1970",
                "Its most recent eruption was in 1970",
                "",
            ),
            ("Horarios de misas", "Mass times", ""),
            ("Pertenece a la junta vecinal", "It belongs to the town council", ""),
            ("Visita gratuita", "Free visits", "Visita libera"),
            (
                "El monasterio se fundó en el siglo III",
                "The monastery was founded in the 3rd century",
                "",
            ),
            ("En 1800 a petición del papa", "In 1800 at the request of the Pope", ""),
            (
                "Entre 1300 y 1330 se renovó tras el traslado de 1320",
                "Between 1300 and 1330 it was renovated after the transfer of 1320",
                "",
            ),
            (
                "Sin reserva, no se exige reserva",
                "No reservation required",
                "All museums",
            ),
            ("Tarifas de entrada 4 €", "Admission fee €4", "| Adult | €4 |"),
            (
                "La torre pasó a los duques",
                "The tower passed to the dukes",
                "The region passed to the dukes.",
            ),
        ]:
            with self.subTest(es=es):
                self.assertTrue(revisar_par(par(es, "", q)))
                self.assertTrue(revisar_par(par("", en, q)))

    def test_pendientes(self):
        x = par("Se conocía originalmente como Valle", "Originally called Valley")
        self.assertTrue(revisar_par(x, "Discrepancia en el nombre original"))
        self.assertFalse(revisar_par(x, "Discrepancia sobre el aforo"))
        self.assertTrue(
            revisar_par(
                par("Tarifa de 2 €", "Admission fee €2"),
                "Solo se deduce por el orden de las pestañas",
            )
        )
        self.assertTrue(
            revisar_par(par("Acompañantes o cuidadores", "Carers", "Carers"))
        )
        self.assertFalse(revisar_par(par("Cuidadores", "Carers", "Carers")))

    def test_positivos(self):
        for x in [
            par("Visita sin guía", "Self-guided visit", "Visita libera"),
            par("Entre 1700 y 1720 tras 1690", "Between 1700 and 1720 after 1690"),
            par(
                "La región pasó a la corona",
                "The region passed to the Crown",
                "The region passed to the Crown",
            ),
            par("El volcán entró en erupción en 1900", "The volcano erupted in 1900"),
            par(
                "La abadía se fundó en el siglo XII",
                "The abbey was founded in the 12th century",
            ),
            par("El puente es de piedra", "The stone bridge stands in Oxford"),
        ]:
            self.assertFalse(revisar_par(x))

    def test_operador_y_restricciones(self):
        aviso = par("Informarse previamente", "Check in advance") | {
            "url": "https://operator.example"
        }
        visita = par("Visita a las cuatro", "Tour at four") | {
            "url": "https://other.example"
        }
        limite = par("Puente no accesible", "Bridge inaccessible")
        x = {"incluidos": {"P1": aviso, "N1": visita, "S1": limite}, "descartes": {}}
        self.assertEqual(filtrar(x)["incluidos"], {"P1": aviso, "S1": limite})

    def test_mismos_controles(self):
        pares = {k: par("Vadear el río", "Ford the river") for k in ("S1", "N1", "P1")}
        self.assertFalse(filtrar({"incluidos": pares, "descartes": {}})["incluidos"])

    def test_tabla(self):
        url = "https://operator.example"
        a = par("Adulto 8 €", "Adult €8", "Museum A\nPrices\n| Adult | €8 |") | {
            "url": url
        }
        b = par("Niño 3 €", "Child €3", "| Child | €3 |") | {"url": url}
        r = {"incluidos": {"P1": a, "N1": b}, "descartes": {}}
        for salto, esperado in [
            ([], True),
            (["Museum B"], False),
            (["| Group | Price |", "| --- | --- |"], False),
        ]:
            lineas = ["Museum A", "Prices", "| Adult | €8 |", *salto, "| Child | €3 |"]
            p = {"a": {"url": url, "lineas": dict(enumerate(lineas))}}
            self.assertEqual("N1" in filtrar(r, p)["incluidos"], esperado)

    def test_reaparicion(self):
        primero = filtrar(
            {
                "incluidos": {
                    "N1": par("La zona pertenece a la junta", "Local jurisdiction")
                },
                "descartes": {},
            }
        )
        siguiente = filtrar(
            primero | {"incluidos": {"S7": par("Otra versión", "Local jurisdiction")}}
        )
        self.assertFalse(siguiente["incluidos"])
