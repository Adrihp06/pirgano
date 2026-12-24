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
        q = "Green Abbey is a medieval abbey in Bayside."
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
            "label": "River Castle",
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
                "Blue Peak is a mountain near a village in Westport.",
            )
        )
        self.assertTrue(
            self.acepta(
                "Jardins del Port",
                "nature.park_garden",
                "Els Jardins del Port son jardins municipals en Westport.",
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
        q = "Pine Church is a medieval church in Westport."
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
            + "\nSe reconstruye la casa de Elena Verde.\n12345 Valle."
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
            "label": "Pine Brook church",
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

    def test_sin_historial(self):
        for nombre, tipo, q in [
            (
                "Lake Pine",
                "nature.water",
                "Lake Pine is a freshwater lake in the mountains.",
            ),
            (
                "Oak Walk",
                "nature.trail",
                "Oak Walk is a forest trail across the valley.",
            ),
            ("South Beach", "nature.beach", "South Beach is a sandy beach in the bay."),
            (
                "Oak Museum",
                "attraction.museum",
                "Oak Museum is a regional museum in town.",
            ),
            (
                "Oak Stadium",
                "entertainment.venue",
                "Oak Stadium is a football stadium in the city.",
            ),
            ("Oak Zoo", "attraction.family", "Oak Zoo is a zoo in the capital."),
            (
                "Oak Island",
                "nature.area",
                "Oak Island is a small island off the coast.",
            ),
        ]:
            with self.subTest(tipo=tipo):
                self.assertFalse(self.acepta(nombre, tipo, q))
                q = q[:-1] + " in Westport."
                self.assertTrue(self.acepta(nombre, tipo, q))
                for prefix in [
                    "# Other places\n",
                    "Hill Town is a town in the valley.\n",
                    "## Nearby\n",
                ]:
                    self.assertFalse(self.acepta(nombre, tipo, q, texto=prefix + q))
                self.assertFalse(
                    self.acepta(nombre, tipo, nombre + " is a hotel near the park.")
                )

    def test_uso_y_contradiccion_posterior(self):
        q = "Pine Church is a parish church in Westport."
        tipo = "culture.worship"
        self.assertTrue(self.acepta("Pine Church", tipo, q))
        for aviso in [
            "The building was deconsecrated in 1990.",
            "It is now a museum.",
            "Ya no se utiliza para el culto.",
            "This is a former parish church.",
        ]:
            self.assertTrue(self.acepta("Pine Church", tipo, q, texto=q + " " + aviso))
        for aviso in ["It is not a church.", "Pine Church is actually a hotel."]:
            self.assertTrue(
                prueba(
                    tipo,
                    "Pine Church",
                    {"cita": q, "categoria": tipo, "alcance": "mismo objeto"},
                    [q, aviso],
                )
            )

    def test_alias_no_acredita_clase(self):
        i = {
            "wikidata": "test",
            "label": "North Castle",
            "wikipedia": {"es": "https://es.wikipedia.org/wiki/Castillo_del_Norte"},
        }
        q = "El Castillo del Norte es una fortaleza medieval en Valle."
        self.assertTrue(self.acepta("North Castle", "attraction.castle", q, entidad=i))
        self.assertFalse(self.acepta("South Castle", "attraction.castle", q, entidad=i))
        for s in [
            "una tienda en la ciudad",
            "una novela sobre un castillo",
            "un edificio junto a una fortaleza",
            "una parte de un castillo",
            "un barrio antiguo. El castillo es medieval",
        ]:
            self.assertFalse(
                self.acepta(
                    "North Castle",
                    "attraction.castle",
                    "El Castillo del Norte es " + s + ".",
                    entidad=i,
                )
            )

    def test_predecesor(self):
        q = "La iglesia del Puerto es una iglesia barroca en Valle."
        self.assertTrue(
            self.acepta(
                "Iglesia del Puerto",
                "culture.worship",
                q,
                texto=q + " Hay restos de la antigua mezquita.",
            )
        )
        self.assertTrue(
            self.acepta(
                "Iglesia del Puerto",
                "culture.worship",
                q,
                texto=q + " El edificio fue desacralizado.",
            )
        )

    def test_conflictos_de_otro_sujeto(self):
        q = "Cedar Castle is a castle in Westport."
        for detalle, ok in [
            ("The chapel is not a castle.", True),
            ("The tower of Cedar Castle is not a castle.", True),
            ("Cedar Castle is not in Westport.", False),
            ("Cedar Castle is actually a replica.", False),
            ("It was closed for repairs in 1900.", True),
        ]:
            self.assertEqual(
                self.acepta(
                    "Cedar Castle",
                    "attraction.castle",
                    q,
                    localidad="Westport",
                    texto=q + "\n" + detalle,
                ),
                ok,
            )
        self.assertFalse(
            self.acepta(
                "Cedar Castle",
                "attraction.castle",
                "Cedar Castle is a castle in Southport, not in Westport.",
                localidad="Westport",
            )
        )

    def test_ubicacion_necesaria(self):
        for q in [
            "North Castle is a historic castle.",
            "North Castle is a castle near Westport.",
            "North Castle is a castle in the region.",
        ]:
            self.assertFalse(self.acepta("North Castle", "attraction.castle", q))
        self.assertFalse(
            self.acepta(
                "North Castle",
                "attraction.castle",
                "North Castle is a fortress in Bayside.",
                localidad="Southport",
            )
        )

    def test_localidad_en_el_nombre_no_basta(self):
        self.assertFalse(
            self.acepta(
                "Castle of Westport",
                "attraction.castle",
                "Castle of Westport is a castle in Bayside.",
                localidad="Westport",
            )
        )
        self.assertFalse(
            self.acepta(
                "North Castle",
                "attraction.castle",
                "North Castle is a castle in Bayside.",
                entidad={"wikidata": "test", "description": "hotel in Bayside"},
            )
        )

    def test_existencia(self):
        q = "Moon Castle is a castle in the town of Bayside."
        for contexto, ok in [
            (q, True),
            (q + " It was never built.", False),
            (q + " The building was demolished.", False),
            ("# Fictional places\n" + q, False),
            (q + " The shop was demolished.", True),
            (q + " This page is about a novel.", False),
        ]:
            self.assertEqual(
                self.acepta(
                    "Moon Castle",
                    "attraction.castle",
                    q,
                    localidad="Bayside",
                    texto=contexto,
                ),
                ok,
            )

    def test_clase_subordinada(self):
        for texto, ok in [
            ("Old Mill is a building that houses a museum in Bayside.", False),
            ("Old Mill is a complex containing a museum in Bayside.", False),
            ("Old Mill contains a museum in Bayside.", False),
            ("Old Mill is a museum that houses a library in Bayside.", True),
            ("Old Mill is an art museum within the city of Bayside.", True),
            ("Old Mill es un edificio que alberga un museo en Bayside.", False),
            ("Old Mill es un museo en el centro de Bayside.", True),
        ]:
            with self.subTest(texto=texto):
                self.assertEqual(
                    self.acepta(
                        "Old Mill", "attraction.museum", texto, localidad="Bayside"
                    ),
                    ok,
                )

    def test_etiqueta_con_id_comun(self):
        l = {
            "name": "Blue Abbey",
            "type": "culture.worship",
            "wikidata": "test",
            "locality": "Valle",
        }
        v = {
            "categoria": l["type"],
            "cita": "La Abadía Azul es una abadía en Valle.",
            "alcance": "mismo objeto",
        }
        for codigo, ok in [("test", True), ("other", False)]:
            i = {"wikidata": codigo, "label": "Abadía Azul"}
            self.assertEqual(
                not prueba(l["type"], l["name"], v, [v["cita"]], lugar=l, identidad=i),
                ok,
            )

    def test_complemento_geografico(self):
        for s, ok in [
            (
                "Stone Hall is a public library in the museum district of Bayside.",
                False,
            ),
            ("Stone Hall is an archive adjacent to a museum in Bayside.", False),
            ("Stone Hall is a regional museum in Bayside.", True),
        ]:
            self.assertEqual(self.acepta("Stone Hall", "attraction.museum", s), ok)
