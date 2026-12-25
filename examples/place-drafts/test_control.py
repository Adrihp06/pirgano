import unittest
from datetime import date

from alcance import firma_auditoria
from control import (
    FRASE,
    PRACTICO,
    contradichas,
    monedas,
    motivos,
    omision,
    poner_fechas,
    revisar_aviso,
    sanear,
    sin_fechas,
    valida_revision,
)

NADA = {"hoy": "", "estado": "no aplica", "apoyo": "", "cierre": ""}
IDENTIDAD = {
    "cita": "Blue tower is a tower in Bayside.",
    "sujeto": "Blue tower",
    "nombre": "Blue tower",
    "clase": "tower",
    "naturaleza": "objeto físico",
    "existe": "sí",
    "mismo": "sí",
    "tipo": "sí",
    "reparo": "",
    "donde": "",
    "localidad": "no consta",
    "equivale": "sí",
    "discrepancias": [],
}
LIMPIO = {"contradicciones": [], "omisiones": []}


class Control(unittest.TestCase):
    def setUp(self):
        self.hoy = date(2030, 1, 1)
        self.d = {
            "campo": "horario",
            "que": "museum",
            "valor": "10-18",
            "temporada": "2030",
            "consultado": "2030-01-01",
            "fuente": "official",
            "cita": "2030 Museum 10-18",
            "condiciones": [
                {
                    "cita": "Closed Mondays. Last entry 17.",
                    "en": "Closed Mondays. Last entry 17.",
                }
            ],
        }
        self.v = dict.fromkeys(PRACTICO, "") | {"uso": NADA}
        self.v.update(
            aviso_en="2030 Museum 10-18. Closed Mondays. Last entry 17.",
            aviso_es="2030 Museo 10-18. Lunes cerrado. Última entrada 17.",
        )

    def test_monedas(self):
        for t, m in (
            ("Fr. 9.50", {"CHF"}),
            ("SFr. 12", {"CHF"}),
            ("12 Fr.", {"CHF"}),
            ("120 Kč", {"CZK"}),
            ("80 kr", {"kr"}),
            ("Friday 10", set()),
            ("5 € / £4", {"EUR", "GBP"}),
        ):
            self.assertEqual(monedas(t), m, t)

    def test_fechas_de_un_cierre(self):
        for k, en, estado, mal in (
            ("P1", "The museum is closed.", "", True),
            ("P1", "Closed on Mondays.", "", False),
            ("P1", "Closed from October to March.", "", False),
            ("P1", "Open from 5 April to 30 June: 10-17.", "", True),
            ("P1", "Open from 5 April to 30 June 2030: 10-17.", "", False),
            ("P1", "Entry from 9.30 to 17.45 every day.", "", False),
            (
                "P1",
                "5 April to 30 June: 10-17. The page does not state the year.",
                "",
                False,
            ),
            ("S1", "The bridge was closed off by a wall.", "no aplica", False),
            ("S1", "The bridge is closed.", "cierre anunciado", True),
        ):
            self.assertEqual(bool(sin_fechas(k, en, estado)), mal, en)
            nuevo, es = poner_fechas(k, en, "x.", estado)
            self.assertFalse(sin_fechas(k, nuevo, estado))
            self.assertEqual(es != "x.", mal)

    def test_condicion_integrada(self):
        """La condición añadida se dice con otras palabras, pero sus cifras siguen contando."""
        c = [{"cita": "Last entry 17.", "en": "", "integrada": True}]
        d = self.d | {"condiciones": c}
        v = self.v | {
            "aviso_en": "2030: 10-18, entry until 17.",
            "aviso_es": "2030: 10-18, entrada hasta las 17.",
        }
        self.assertFalse(revisar_aviso(d, v, self.hoy))
        v["aviso_en"] = v["aviso_en"].replace("17", "16")
        self.assertTrue(revisar_aviso(d, v, self.hoy))

    def test_cierre_y_acceso(self):
        self.assertFalse(revisar_aviso(self.d, self.v, self.hoy))
        self.v["aviso_en"] = self.v["aviso_en"].replace("Closed Mondays. ", "")
        self.assertTrue(revisar_aviso(self.d, self.v, self.hoy))

    def test_vigencia_servicio_y_fuente(self):
        for cambio in [
            {"temporada": "2031"},
            {"que": "restaurant"},
            {"que": "Mass"},
            {"consultado": "2020-01-01"},
            {"fuente": "unproven"},
        ]:
            self.assertTrue(revisar_aviso(self.d | cambio, self.v, self.hoy))

    def test_tarifa(self):
        d = self.d | {
            "campo": "precio",
            "que": "adult",
            "valor": "8 €",
            "cita": "Adult 8 €",
            "temporada": "",
            "condiciones": [],
        }
        v = self.v | {"aviso_en": "Adult 8 €", "aviso_es": "Adulto 8 €"}
        self.assertFalse(revisar_aviso(d, v, self.hoy))
        for cambio in [
            {"alcance": "descuento solo con tarjeta"},
            {"aviso_es": "Adulto 9 €"},
            {"aviso_es": "Adulto 8 £"},
            {"requisitos": "falta reserva previa"},
        ]:
            self.assertTrue(revisar_aviso(d, v | cambio, self.hoy))
        self.assertTrue(revisar_aviso(d | {"que": ""}, v, self.hoy))

    def test_identidad_y_utilidad(self):
        v = {
            "identidad": IDENTIDAD,
            "borrador": LIMPIO,
            "S1": dict.fromkeys(FRASE, "") | {"uso": NADA},
            "P1": self.v,
        }
        items = ["S1", "P1"]
        self.assertFalse(valida_revision(v, items))
        for k, key in [
            ("identidad", "reparo"),
            ("S1", "reparo_es"),
            ("S1", "reparo_utilidad"),
            ("P1", "cierres"),
            ("P1", "temporada"),
        ]:
            self.assertTrue(motivos(v[k] | {key: "duda"}))
            self.assertTrue(
                valida_revision(
                    v | {k: {a: b for a, b in v[k].items() if a != key}}, items
                )
            )

    def test_control_invalido_por_separado(self):
        frase = dict.fromkeys(FRASE, "") | {"uso": NADA}
        bueno = {"identidad": IDENTIDAD, "borrador": LIMPIO, "S1": frase, "S2": frase}
        for clave, malo in [
            ("S2", None),
            ("S2", frase | {"uso": NADA | {"estado": "quizá"}}),
            ("S2", frase | {"uso": ""}),
            ("identidad", IDENTIDAD | {"naturaleza": "castillo"}),
            ("identidad", IDENTIDAD | {"existe": True}),
        ]:
            v = sanear(bueno | {clave: malo}, ["S1", "S2"])
            self.assertEqual([k for k in v if "invalido" in v[k]], [clave])
            self.assertTrue(motivos(v[clave]))
        for v in (None, [], {"S9": frase}):
            self.assertTrue(
                all("invalido" in x for x in sanear(v, ["S1", "S2"]).values())
            )

    def test_contradicciones_y_omisiones(self):
        c = {"claves": ["S1", "S2"], "conserva": "S2", "motivo": "cerró"}
        frase = dict.fromkeys(FRASE, "") | {"uso": NADA}
        v = {"identidad": IDENTIDAD, "S1": frase, "S2": frase}
        for malo in (None, {}, {"contradicciones": [c | {"conserva": "S9"}]}):
            self.assertIn(
                "invalido", sanear(v | {"borrador": malo}, ["S1", "S2"])["borrador"]
            )
        b = LIMPIO | {"contradicciones": [c]}
        self.assertFalse(valida_revision(v | {"borrador": b}, ["S1", "S2"]))
        self.assertEqual(set(contradichas(b, {"S1", "S2"})), {"S1"})
        self.assertEqual(contradichas(b, {"S1"}), {})
        b = {"contradicciones": [c | {"conserva": ""}]}
        self.assertEqual(set(contradichas(b, {"S1", "S2"})), {"S1", "S2"})
        o = {
            "en": "It closed in 2020.",
            "es": "Cerró en 2020.",
            "cita": "È chiuso dal 2020",
        }
        self.assertEqual(omision(o, ["Museo.", "È chiuso dal 2020."])["indice"], 1)
        self.assertIsNone(omision(o, ["È chiuso dal 2021."]))
        self.assertIsNone(omision(o | {"es": "Cerró."}, ["È chiuso dal 2020."]))

    def test_mes_con_nombre(self):
        d = self.d | {
            "valor": "Du 04/04 au 12/07 10:00-18:00",
            "cita": "Du 04/04 au 12/07 10:00-18:00",
            "temporada": "Du 04/04 au 12/07",
            "condiciones": [],
        }
        v = self.v | {
            "aviso_en": "4 April to 12 July: 10:00-18:00",
            "aviso_es": "Del 4 de abril al 12 de julio: 10:00-18:00",
        }
        self.assertFalse(revisar_aviso(d, v, self.hoy))
        self.assertTrue(
            revisar_aviso(
                d, v | {"aviso_en": "4 April to 12 May: 10:00-18:00"}, self.hoy
            )
        )

    def test_cita_inventada(self):
        v = {
            "identidad": IDENTIDAD,
            "borrador": LIMPIO,
            "S1": dict.fromkeys(FRASE, "") | {"uso": NADA | {"cierre": "Shut"}},
        }
        self.assertFalse(valida_revision(v, ["S1"]))
        self.assertTrue(valida_revision(v, ["S1"], [IDENTIDAD["cita"]]))
        self.assertFalse(valida_revision(v, ["S1"], [IDENTIDAD["cita"], "Shut."]))

    def test_sin_prueba_de_gratuidad(self):
        dato = self.d | {
            "campo": "precio",
            "que": "self-guided",
            "valor": "visita lliure",
            "cita": "visita lliure",
            "temporada": "",
            "condiciones": [],
        }
        aviso = self.v | {"aviso_en": "Free admission", "aviso_es": "Entrada gratuita"}
        self.assertTrue(revisar_aviso(dato, aviso, self.hoy))
        dato |= {"valor": "entrada gratuïta", "cita": "entrada gratuïta"}
        self.assertFalse(revisar_aviso(dato, aviso, self.hoy))

    def test_intervalo_y_reserva(self):
        dato = self.d | {
            "campo": "reserva",
            "que": "tour",
            "valor": "7 days",
            "cita": "Book 7 days ahead",
            "temporada": "",
            "condiciones": [{"cita": "Groups of 6–10", "en": "Groups of 6–10"}],
        }
        aviso = self.v | {
            "aviso_en": "Book 7 days ahead",
            "aviso_es": "Reservar con 7 días de antelación",
        }
        self.assertTrue(revisar_aviso(dato, aviso, self.hoy))
        aviso.update(
            aviso_en="Groups of 6–10. Book 7 days ahead",
            aviso_es="Grupos de 6–10. Reservar con 7 días de antelación",
        )
        self.assertFalse(revisar_aviso(dato, aviso, self.hoy))

    def test_salida_sintetica(self):
        import json
        import runpy
        import sys
        import tempfile
        from pathlib import Path
        from unittest.mock import patch

        with tempfile.TemporaryDirectory() as carpeta:
            root = Path(carpeta)
            for path in ["lugares", "auditoria", "paginas/a"]:
                (root / path).mkdir(parents=True)

            def escribir(path, x):
                (root / path).write_text(json.dumps(x) + "\n")

            escribir(
                "registro.jsonl",
                {
                    "id": "a",
                    "tipo": "attraction.historic_site",
                    "alcance": "",
                    "identidad": "q",
                    "estado": "con ficha",
                    "motivo": "",
                },
            )
            item = {
                "id": "a",
                "type": "attraction.historic_site",
                "name": "Blue tower",
            }
            escribir("lugares.jsonl", item)
            frase = {
                "frase": "Blue tower is a tower in Bayside.",
                "es": "Torre azul.",
                "bloque": "resumen",
                "hechos": ["F1"],
                "reparos": [],
            }
            page = {
                "n": 1,
                "url": "https://example.org/",
                "leida": "2030-01-01",
                "titulo": "Tower",
                "fuente": "site",
                "filtro": {"respuesta": "es del lugar"},
            }
            (root / "paginas/a/1.md").write_text(
                "header\n---\nBlue tower is a tower in Bayside."
            )
            escribir(
                "lugares/a.json",
                {
                    "id": "a",
                    "lugar": item,
                    "identidad": {"label": "Tower", "wikidata": "q"},
                    "identidad_dudosa": False,
                    "estado_pirgano": "site",
                    "paginas": [page],
                    "practicos": [],
                    "hechos": {"F1": {"cita": "Blue tower is a tower in Bayside."}},
                    "en": {"frases": [frase]},
                },
            )
            for tipo, utilidad, esperado in [
                ("", "", "con borrador"),
                ("", "publicidad", "sin información"),
                ("otro tipo", "", "dudoso"),
                ("", "", "con borrador"),
            ]:
                escribir(
                    "auditoria/a.json",
                    {
                        "contexto": firma_auditoria(
                            json.loads((root / "lugares/a.json").read_text()), root
                        ),
                        "resultado": {
                            "borrador": LIMPIO,
                            "identidad": IDENTIDAD | {"reparo": tipo},
                            "S1": dict.fromkeys(FRASE, "")
                            | {"reparo_utilidad": utilidad, "uso": NADA},
                        },
                    },
                )
                with patch.object(sys, "argv", ["depura.py", carpeta, "2030-01-01"]):
                    runpy.run_path(str(Path(__file__).with_name("depura.py")))
                salida = json.loads((root / "borradores.jsonl").read_text())
                self.assertEqual(salida["estado"], esperado)
                self.assertEqual(bool(salida["frases"]), esperado == "con borrador")
