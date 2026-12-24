import io
import json
import tempfile
import unittest
from pathlib import Path

from entrada import leer_jsonl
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
        rows = list(map(json.loads, io.StringIO(raw)))
        self.assertEqual([r["id"] for r in rows], ["b", "a"])
        self.assertEqual(rows[0]["website"], "")

    def test_separadores_unicode(self):
        texto = "inicio\u0085medio\u2028otra línea\u2029fin"
        datos = [{"id": "a", "pages": [{"content": texto}]}, {"id": "b"}]
        with tempfile.TemporaryDirectory() as carpeta:
            ruta = Path(carpeta) / "prueba.jsonl"
            for salto in ("\n", "\r\n"):
                with self.subTest(salto=salto):
                    raw = salto.join(json.dumps(x, ensure_ascii=False) for x in datos)
                    ruta.write_bytes(raw.encode("utf-8"))
                    self.assertEqual(list(leer_jsonl(ruta)), datos)
            item = json.loads(fila("a"))
            item["nombre"] = texto
            raw = seleccion(io.StringIO(json.dumps(item, ensure_ascii=False)), 1)
            ruta.write_bytes(raw.encode("utf-8"))
            self.assertEqual([x["name"] for x in leer_jsonl(ruta)], [texto])

    def test_errores(self):
        for rows in ([fila("a")], [fila("a"), fila("a")], [fila("a"), fila("../b")]):
            with self.assertRaises(ValueError):
                seleccion(rows, 2)


if __name__ == "__main__":
    unittest.main()
