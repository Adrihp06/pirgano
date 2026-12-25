import unittest
from unittest.mock import Mock

from alcance import (
    bloqueo,
    comprobar_contexto,
    huella,
    proteger,
    vincular,
    vinculo,
)
from contraste import aplicar, cerrar
from entrada import lugar
from revisar_pares import revisar


class Alcance(unittest.TestCase):
    def setUp(self):
        self.tipo = "attraction.historic_site"
        self.a = {
            "id": "obj",
            "tipo": self.tipo,
            "nombre": "Piedra Blanca",
            "identidad": "q",
            "alcance": "yacimiento",
            "estado": "con borrador",
            "items": {},
            "paginas": {},
        }
        self.a["vinculo"] = vinculo(self.a)

    def test_cache(self):
        a = self.a
        self.assertFalse(bloqueo(vincular(a)))
        for k in ("nombre", "id", "tipo", "identidad", "alcance", "estado"):
            otro = a | {k: "cambio"}
            self.assertNotEqual(huella(a, {}, None), huella(otro, {}, None))
            self.assertTrue(bloqueo(otro))
            self.assertFalse(proteger(a, otro | {"incluidos": {"N1": {}}})["incluidos"])
        self.assertNotEqual(huella(a, {}, True), huella(a, {}, None))
        self.assertNotEqual(
            huella(a, {}, None), huella(a, {"identity": {"label": "B"}}, None)
        )

    def test_exclusion_antes_y_despues(self):
        for cambio in (
            {"estado": "dudoso"},
            {"duda": "otro objeto"},
            {"identidad_dudosa": True},
            {"exclusiones": {"identidad": ["tipo"]}},
            {"vinculo": None},
            {"estado": "sin información"},
        ):
            a = self.a | cambio
            pedir = Mock()
            self.assertFalse(revisar(a, "2030-01-01", pedir, None)["incluidos"])
            pedir.assert_not_called()
            self.assertFalse(aplicar(a, {"duda": ""}, "2030-01-01")["incluidos"])
            self.assertFalse(
                cerrar(a | {"incluidos": {"N1": {}}}, {"N1": ""})["incluidos"]
            )
            self.assertFalse(
                proteger(a, {"incluidos": {"P1": {}, "S1": {}, "N1": {}}})["incluidos"]
            )

    def test_reanudar(self):
        fila = self.a | {"pais": "XX", "lat": 0, "lon": 0}
        l = lugar(fila)
        r = {"lugar": l, "identidad": {"wikidata": "q"}}
        self.assertFalse(comprobar_contexto(l, r, fila, {}))
        self.assertTrue(comprobar_contexto(l, r, fila, fila | {"alcance": "x"}))
        self.assertTrue(comprobar_contexto(l, r, fila | {"identidad": "x"}, {}))
        self.assertTrue(comprobar_contexto(l | {"type": "otro"}, r, fila, {}))
        self.assertTrue(lugar(fila | {"estado": "dudoso"})["identidad_dudosa"])

    def test_desde_cero(self):
        from alcance import incompatible

        for descripcion in [
            "mining disaster",
            "railway accident",
            "batalla en el valle",
        ]:
            self.assertTrue(
                incompatible(self.tipo, {"description": descripcion, "distance_km": 0})
            )
        for descripcion in [
            "historic site on an island",
            "canal in a city",
            "island of the north",
            "palace",
            "fortress near canal",
            "monument in a valley",
            "archaeological site",
            "",
        ]:
            self.assertFalse(incompatible(self.tipo, {"description": descripcion}))
        self.assertFalse(
            incompatible("nature.trail", {"description": "mountain trail"})
        )

    def test_vacio_no_se_rellena(self):
        r = proteger(self.a | {"estado": "sin información"}, {"incluidos": {"N1": {}}})
        self.assertEqual(r["estado"], "sin información")
        self.assertFalse(r["incluidos"])

    def test_recalculo_acotado(self):
        from alcance import abstencion, reanudar

        base = self.a | {
            "incluidos": {"S1": {"es": "Dato", "en": "Fact"}},
            "descartes": {},
        }
        l = {"id": "obj", "name": base["nombre"], "type": self.tipo}
        q = "Piedra Blanca es un monumento en Valle."
        v = {
            "cita": q,
            "sujeto": "Piedra Blanca",
            "nombre": "Piedra Blanca",
            "clase": "monumento",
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
        previo = abstencion(base)

        def run(prev, texto=q):
            return reanudar(base, prev, l, {"wikidata": "q"}, [texto], v)

        self.assertEqual(run(previo), run(base))
        self.assertEqual(run(run(previo)), run(base))
        self.assertFalse(run(previo, "Sin cita")["incluidos"])
        for campo in [
            {"duda": "otro objeto"},
            {"identidad_dudosa": True},
            {"vetos": ["consulta"]},
        ]:
            self.assertFalse(run(previo | campo)["incluidos"])
