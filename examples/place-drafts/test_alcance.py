import unittest
from unittest.mock import Mock

from alcance import (
    bloqueo,
    comprobar_contexto,
    huella,
    proteger,
    prueba,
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

    def test_fuente_positiva(self):
        q = "Piedra Blanca es un yacimiento de época medieval en Valle."
        v = {"categoria": self.tipo, "alcance": "mismo objeto", "cita": q}
        self.assertFalse(prueba(self.tipo, "Piedra Blanca", v, [q]))
        for texto in [
            "Piedra Blanca",
            "Piedra Blanca es un cerro calizo.",
            "Piedra Blanca es un canal de navegación.",
            "Piedra Blanca está junto a un yacimiento.",
        ]:
            self.assertTrue(
                prueba(self.tipo, "Piedra Blanca", v | {"cita": texto}, [texto])
            )
        for k in v:
            self.assertTrue(prueba(self.tipo, "Piedra Blanca", v | {k: ""}, [q]))
        self.assertTrue(prueba(self.tipo, "Piedra Blanca", v, ["otro texto"]))

    def test_tipo(self):
        for tipo, q in [
            ("nature.trail", "La laguna ocupa un valle"),
            ("nature.park_garden", "El lago tiene un islote"),
            ("attraction.castle", "El palacio es un museo"),
        ]:
            self.assertTrue(
                prueba(
                    tipo,
                    "Lugar",
                    {"categoria": tipo, "alcance": "mismo objeto", "cita": q},
                    [q],
                )
            )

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
        self.assertTrue(comprobar_contexto(l, r, fila, fila | {"estado": "dudoso"}))
        self.assertTrue(comprobar_contexto(l, r, fila | {"identidad": "x"}, {}))
        self.assertTrue(comprobar_contexto(l | {"type": "otro"}, r, fila, {}))
        self.assertTrue(lugar(fila | {"estado": "dudoso"})["identidad_dudosa"])

    def test_desde_cero(self):
        from alcance import incompatible

        for descripcion in [
            "canal in a city",
            "coastal hill",
            "island of the north",
            "railway accident",
            "batalla en el valle",
        ]:
            self.assertTrue(
                incompatible(self.tipo, {"description": descripcion, "distance_km": 0})
            )
        for descripcion in [
            "historic site on an island",
            "fortress near canal",
            "monument in a valley",
            "archaeological site",
            "",
        ]:
            self.assertFalse(incompatible(self.tipo, {"description": descripcion}))
        self.assertFalse(
            incompatible("nature.trail", {"description": "mountain trail"})
        )
        self.assertTrue(incompatible("nature.trail", {"description": "crater lake"}))

    def test_interrupcion(self):
        import json
        from pathlib import Path
        from tempfile import TemporaryDirectory

        from alcance import pendiente

        with TemporaryDirectory() as tmp:
            d = Path(tmp)
            self.assertFalse(pendiente(d, "x"))
            (d / "lugares").mkdir()
            (d / "lugares/x.json").write_text(json.dumps({"identidad_dudosa": True}))
            self.assertTrue(pendiente(d, "x"))
            (d / "lugares/x.json").write_text("{}")
            (d / "auditoria").mkdir()
            (d / "auditoria/x.json").write_text(
                json.dumps({"resultado": {"identidad": {"tipo": "otro tipo"}}})
            )
            self.assertTrue(pendiente(d, "x"))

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
        v = {"categoria": self.tipo, "alcance": "mismo objeto", "cita": q}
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
