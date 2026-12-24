import unittest

from alcance import incompatible, prueba


class Sujeto(unittest.TestCase):
    def acepta(
        self, nombre, tipo, q, *, localidad="", alias="", entidad=None, texto=None
    ):
        lugar = {
            "name": nombre,
            "type": tipo,
            "aliases": {"es": alias},
            "locality": localidad,
        }
        v = {"cita": q, "categoria": tipo, "alcance": "mismo objeto"}
        return not prueba(tipo, nombre, v, [texto or q], lugar=lugar, identidad=entidad)

    def test_ruido(self):
        for q in [
            "# Cedar Castle is a castle in Westport.",
            "Photo: Cedar Castle in Westport.",
            "Discover Cedar Castle this summer.",
            "Cedar Castle, Westport, North County",
            "Cedar Castle car park is closed.",
            "The tower of Cedar Castle is a medieval tower.",
            "Cedar Castle is near a historic fort.",
            "Visit Cedar Castle on Saturday.",
            "Cedar Castle is open on Sundays.",
        ]:
            with self.subTest(q=q):
                self.assertFalse(self.acepta("Cedar Castle", "attraction.castle", q))
        q = "Cedar Castle is a fortress in Westport."
        self.assertFalse(
            self.acepta("Cedar Castle", "attraction.castle", q, texto="## " + q)
        )
        self.assertTrue(self.acepta("Cedar Castle", "attraction.castle", q))

    def test_homonimos(self):
        q = "Green Abbey is a former abbey in Bayside."
        self.assertTrue(
            self.acepta("Green Abbey", "culture.worship", q, localidad="Bayside")
        )
        self.assertFalse(
            self.acepta("Green Abbey", "culture.worship", q, localidad="Southport")
        )
        self.assertFalse(
            self.acepta(
                "Green Abbey",
                "culture.worship",
                q.replace("in Bayside", "in Bayside near Southport"),
                localidad="Southport",
            )
        )

    def test_alias(self):
        q = "El castillo del Río es una fortaleza en Valle."
        i = {
            "wikidata": "test",
            "wikipedia": {
                "es": "https://es.wikipedia.org/wiki/Castillo_del_Río_(Valle)"
            },
        }
        self.assertTrue(self.acepta("River Castle", "attraction.castle", q, entidad=i))
        self.assertFalse(
            self.acepta(
                "River Castle",
                "attraction.castle",
                q.replace("Valle", "Villa"),
                entidad=i,
            )
        )
        self.assertFalse(
            self.acepta(
                "River Castle", "attraction.castle", q, alias="Castillo del Río"
            )
        )

    def test_partes(self):
        i = {
            "wikidata": "test",
            "description": "palacio en Valle Azul",
            "label": "Valle Azul",
        }
        q = "Esta sala es una estancia con dos arcos y una bóveda."
        t = "Valle Azul\n# Sala Espejo\n\n" + q
        self.assertTrue(
            self.acepta(
                "Sala Espejo, Valle Azul",
                "attraction.historic_site",
                q,
                entidad=i,
                texto=t,
            )
        )
        self.assertFalse(
            self.acepta(
                "Sala Espejo, Valle Azul",
                "attraction.historic_site",
                q,
                entidad=i,
                texto=t.replace("Sala Espejo", "Sala Norte"),
            )
        )
        self.assertFalse(
            self.acepta(
                "Sala Espejo, Valle Azul",
                "attraction.historic_site",
                "Valle Azul es un palacio en la ciudad.",
                entidad=i,
            )
        )

    def test_sujeto_y_proximidad(self):
        self.assertFalse(
            self.acepta("Blue Lake", "nature.trail", "The trail overlooks Blue Lake.")
        )
        self.assertFalse(
            self.acepta(
                "Blue Lake", "nature.trail", "Blue Lake is a lake with a walking trail."
            )
        )
        self.assertTrue(
            self.acepta(
                "Blue Peak",
                "nature.mountain",
                "Blue Peak is a mountain near a village.",
            )
        )
        self.assertTrue(
            self.acepta(
                "Jardins del Port",
                "nature.park_garden",
                "Els Jardins del Port son jardins municipals.",
            )
        )
        self.assertTrue(
            incompatible("nature.trail", {"description": "laguna volcánica"})
        )
        self.assertTrue(
            incompatible("attraction.castle", {"description": "palace and museum"})
        )

    def test_sujeto_no_es_actividad(self):
        lugar = {"name": "Pine Church", "type": "culture.worship"}
        q = "Pine Church is a former church on the hill."
        registro = {}
        v = {"categoria": lugar["type"], "alcance": "mismo objeto", "cita": q}
        self.assertFalse(
            prueba(
                lugar["type"], lugar["name"], v, ["# History\n" + q], registro=registro
            )
        )
        self.assertEqual(registro["linea"], 2)
        self.assertIn("sin inferir", registro["uso"])
        self.assertFalse(
            self.acepta(
                "Pine Church", "culture.worship", "Pine Church is open for weddings."
            )
        )

    def test_parte_no_es_conjunto(self):
        self.assertFalse(
            self.acepta(
                "Cloud Museum",
                "attraction.museum",
                "Cloud Museum is a village near a museum.",
            )
        )
        self.assertFalse(
            self.acepta(
                "Cloud Palace",
                "attraction.historic_site",
                "The chapel of Cloud Palace is a monument in town.",
            )
        )
        self.assertFalse(
            self.acepta(
                "Blue Museum",
                "attraction.museum",
                "The gift shop at Blue Museum is in a historic building.",
            )
        )

    def test_dedicacion(self):
        q = "Casa Museo dedicada a la escritora. Elena Verde nació en esta calle."
        t = (
            "# Casa Museo Elena Verde\n"
            + q
            + "\nSe reconstruye la casa de Elena Verde."
        )
        for texto, ok in [
            (t, True),
            (t.splitlines()[0] + "\n" + q, False),
            (t.replace("Museo Elena", "Museo Ana"), False),
        ]:
            self.assertEqual(
                self.acepta(
                    "Casa Museo de Elena Verde",
                    "attraction.museum",
                    q,
                    texto=texto,
                    entidad={"osm": "example"},
                ),
                ok,
            )

    def test_sede_dos_menciones(self):
        i = {
            "wikidata": "test",
            "wikipedia": {"en": "https://en.wikipedia.org/wiki/Pine_Brook_church"},
        }
        q = "The church of Saint Mary in Pine Brook village is a timber structure."
        t = q + "\nThe timber church at Pine Brook was rebuilt."
        for texto, ok in [
            (t, True),
            (q, False),
            (t.replace("at Pine Brook", "at North Bay"), False),
        ]:
            self.assertEqual(
                self.acepta(
                    "Pine Brook church", "culture.worship", q, texto=texto, entidad=i
                ),
                ok,
            )
