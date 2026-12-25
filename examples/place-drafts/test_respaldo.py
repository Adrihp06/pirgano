import unittest

from respaldo import candidatas, contrastar, respaldada

LUGAR = {"id": "x", "name": "Elm Lake", "type": "nature.water", "country": "XX"}
WIKI = "Elm Lake is a round lake in Bayside at 600 m, beside Oak Street, first drained in 1840 by monks."


class Respaldo(unittest.TestCase):
    def pide(self, riesgo, resto="Elm Lake is round.", mapa=None, fuera=(), datos=()):
        hecho = f"Elm Lake: {riesgo[0][0]}."
        hechos = {"F1": {"afirmacion": hecho, "cita": WIKI}}
        partes = [
            dict(zip(("texto", "clase", "fuente", "apoyo", "choca"), r)) for r in riesgo
        ]

        def modelo(sis, m, nivel, etapa, ident, valida=None):
            return {
                "D1": [dict(p) for p in partes] if etapa == "respaldo" else resto
            }, ""

        return contrastar(
            LUGAR,
            hechos,
            [],
            list(fuera),
            mapa or {},
            datos,
            [WIKI],
            ["Elm Lake"],
            "low",
            modelo,
        )["F1"]

    def test_el_terreno_decide(self):
        r = ("at 600 m", "altitud", "M1", "x", "no")
        self.assertTrue(
            self.pide([r], mapa={"altitud": [100, 120]})["riesgo"][0]["reparo"]
        )
        x = self.pide([r], mapa={"altitud": [590, 610]})
        self.assertEqual(x["resto"], "Elm Lake: at 600 m.")
        # Aunque el modelo no lo vea, la cuenta lo confirma.
        r = ("at 600 m", "altitud", "", "", "no")
        self.assertTrue(
            self.pide([r], mapa={"altitud": [590, 610]})["riesgo"][0]["apoyo"]
        )

    def test_calles(self):
        for texto, ok in (
            ("Oak Street", True),
            ("Pine Street", False),
            ("Oak Street and Pine Street", False),
        ):
            x = self.pide(
                [(texto, "calle", "", "", "no")], mapa={"calles": ["Oak Street"]}
            )
            self.assertEqual(bool(x["riesgo"][0]["apoyo"]), ok, texto)

    def test_sin_apoyo_se_quita(self):
        r = ("1840", "fecha", "", "", "no")
        x = self.pide([r])
        self.assertEqual(
            (x["resto"], x["riesgo"][0]["apoyo"]), ("Elm Lake is round.", "")
        )
        self.assertEqual(self.pide([r], "Drained in 1840.")["resto"], "")

    def test_otra_web(self):
        r = ("1840", "fecha", "W1", "The lake was emptied in 1840", "no")
        web = (
            "https://a.example",
            "Lake",
            "The lake was emptied in 1840 by the abbey.",
        )
        self.assertEqual(self.pide([r], fuera=[web])["riesgo"][0]["url"], web[0])
        otra = ("https://a.example", "Lake", "The lake was emptied in 1841.")
        self.assertTrue(self.pide([r], fuera=[otra])["riesgo"][0]["reparo"])
        # Una web que copia el artículo no es otra fuente.
        r = ("1840", "fecha", "W1", WIKI, "no")
        self.assertTrue(
            self.pide([r], fuera=[("https://b.example", "", WIKI)])["riesgo"][0][
                "reparo"
            ]
        )

    def test_varias_ediciones_son_una(self):
        h = [
            {"fuente": "wikipedia", "cita": "Built in 1840."},
            {"fuente": "wikipedia", "cita": "Erbaut 1840."},
        ]
        self.assertEqual(respaldada("Built in 1840.", h), ["1840"])
        h.append({"fuente": "official", "cita": "Since 1840."})
        self.assertFalse(respaldada("Built in 1840.", h))

    def test_medidas_en_letras(self):
        h = [{"fuente": "wikipedia", "cita": "Té quasi cinc quilòmetres."}]
        self.assertEqual(respaldada("It is almost five kilometres long.", h), ["5"])
        self.assertFalse(respaldada("It has five gates.", h))
        h[0]["respaldo"] = [{"texto": "five kilometres", "apoyo": "Mide 5 km."}]
        self.assertFalse(respaldada("It is almost five kilometres long.", h))

    def test_candidatas(self):
        h = [{"cita": "It was drained in 1840.", "url_articulo": "a"}]
        notas = {
            "a": [
                [
                    "It was drained in 1840.",
                    ["https://dam.example/1", "https://fr.wikipedia.org/x"],
                ],
                ["", ["https://other.example"]],
            ]
        }
        urls = candidatas(LUGAR | {"website": "https://own.example"}, h, notas, set())
        self.assertEqual(
            urls,
            ["https://own.example", "https://dam.example/1", "https://other.example"],
        )


if __name__ == "__main__":
    unittest.main()
