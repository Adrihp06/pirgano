import unittest

from idiomas import de_pirgano, elegir, enlaces, lenguas


def dato(*v, **mas):
    return [
        {"rank": "normal", "mainsnak": {"datavalue": {"value": {"id": x}}}} | mas
        for x in v
    ]


class Idiomas(unittest.TestCase):
    """Un pueblo de una región con lengua propia dentro de un país con otra."""

    def setUp(self):
        self.E = {
            "Q1": {"claims": {"P131": dato("Q2"), "P17": dato("Q9")}},
            "Q2": {"claims": {"P131": dato("Q3")}},
            "Q3": {"claims": {"P131": dato("Q9"), "P37": dato("Qes", "Qca")}},
            "Q4": {"claims": {"P131": dato("Q9"), "P17": dato("Q9")}},
            "Q9": {
                "claims": {"P37": dato("Qes") + dato("Qla", qualifiers={"P582": [1]})}
            },
        }
        self.codigo = {"Qes": "es", "Qca": "ca", "Qla": "la"}

    def test_zona(self):
        self.assertEqual(lenguas("Q1", self.E, self.codigo), (["ca", "es"], ["es"]))
        self.assertEqual(lenguas("Q4", self.E, self.codigo), (["es"], ["es"]))
        self.assertEqual(lenguas("Q7", self.E, self.codigo), ([], []))

    def test_articulos_de_pirgano(self):
        def van(*A):
            i = {
                "articles": [
                    dict(zip(("language", "local", "url"), (*x, "u"))) for x in A
                ]
            }
            return [x["idioma"] for x in de_pirgano(i)]

        self.assertIsNone(de_pirgano({"wikipedia": {}}))
        self.assertEqual(van(), [])
        self.assertEqual(
            van(("gl", True), ("es", True), ("en", False), ("fr", False)),
            ["gl", "es", "en"],
        )
        self.assertEqual(van(("it", True), ("en", False), ("es", False)), ["it", "en"])
        self.assertEqual(van(("de", False), ("fr", False)), ["de"])
        # Las ediciones escritas por programas vienen aparte y no se leen.
        self.assertEqual(
            de_pirgano({"articles": [], "automatic_articles": [{"language": "ceb"}]}),
            [],
        )

    def test_orden(self):
        def van(idiomas, zona, nacionales):
            x = elegir({k: k for k in idiomas}, zona, nacionales)
            return [z["idioma"] + "*" * z["local"] for z in x]

        self.assertEqual(
            van(["en", "de", "es", "ca"], ["ca", "es"], ["es"]), ["ca*", "es*", "en"]
        )
        self.assertEqual(van(["en", "es", "it"], ["it"], ["it"]), ["it*", "en"])
        self.assertEqual(van(["es", "it", "zh"], ["it"], ["it"]), ["it*", "es"])
        self.assertEqual(van(["it", "zh"], ["it"], ["it"]), ["it*"])
        self.assertEqual(van(["ceb", "sv", "de"], ["en"], ["en"]), ["de"])
        self.assertEqual(van(["ceb"], ["en"], ["en"]), [])

    def test_enlaces(self):
        e = {
            "sitelinks": {
                "cawiki": {"title": "Pont Vell (Vila)"},
                "commonswiki": {"title": "X"},
                "eswikivoyage": {"title": "X"},
            }
        }
        self.assertEqual(
            enlaces(e, {"wikipedia": {"es": "u"}}),
            {"ca": "https://ca.wikipedia.org/wiki/Pont_Vell_(Vila)", "es": "u"},
        )


if __name__ == "__main__":
    unittest.main()
