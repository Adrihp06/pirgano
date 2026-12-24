import json
import unittest

from seleccion import seleccion


def fila(k, web=""):
    return json.dumps(
        {
            "id": k,
            "nombre": "A",
            "tipo": "park",
            "pais": "GB",
            "lat": "0",
            "lon": "0",
            "web_catalogo": web,
        }
    )


class Seleccion(unittest.TestCase):
    def test_orden_y_limite(self):
        raw = seleccion([fila("b"), fila("a", "https://example.org"), "invalida"], 2)
        rows = list(map(json.loads, raw.splitlines()))
        self.assertEqual([r["id"] for r in rows], ["b", "a"])
        self.assertEqual(rows[0]["website"], "")

    def test_errores(self):
        for rows in ([fila("a")], [fila("a"), fila("a")], [fila("a"), fila("../b")]):
            with self.assertRaises(ValueError):
                seleccion(rows, 2)


if __name__ == "__main__":
    unittest.main()
