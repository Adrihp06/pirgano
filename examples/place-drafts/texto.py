"""Texto que ve el modelo y comprobación de citas literales."""

import re
import unicodedata


def limpia(t):
    """Quita las direcciones de enlaces e imágenes. Lo demás queda igual."""
    t = re.sub(r"!\[([^\]]*)\]\([^)]*\)", "", t or "")
    t = re.sub(r"\[((?:[^\[\]]|\[[^\]]*\])*)\]\((?:[^()]|\([^()]*\))*\)", r"\1", t)
    return re.sub(r"\n[ \t]*(?:\n[ \t]*)+", "\n\n", t).strip()


_C = str.maketrans(
    {
        "“": '"',
        "”": '"',
        "„": '"',
        "«": '"',
        "»": '"',
        "’": "'",
        "‘": "'",
        "`": "'",
        "–": "-",
        "—": "-",
        "−": "-",
        "‑": "-",
    }
)


def norma(t):
    """Iguala espacios, comillas, guiones y marcas de markdown. No toca palabras ni cifras."""
    t = unicodedata.normalize("NFC", t or "").translate(_C)
    t = re.sub(r"(?m)^\s*(?:#{1,6}|[*+>-])\s+", "", t)
    t = re.sub(r"\\(?=[^\w\s])", "", t)
    t = re.sub(r"\*+|_{2,}", "", t)
    t = re.sub(r"[_|#]+|-{3,}", " ", t)
    return re.sub(r"\s+", " ", t).strip().casefold()


def literal(cita, *textos):
    if "[…]" in (cita or ""):
        return False
    c = norma(cita)
    return bool(c) and any(c in norma(t) for t in textos)


def cifras(t):
    """Cifras de un texto: 09 y 9 son iguales; 1,200 y 1.200 y 1 200 también."""
    t = unicodedata.normalize("NFKC", t or "")
    t = re.sub(r"(?<=\d)[.,\u202f\u00a0 ](?=\d{3}(?!\d))", "", t)
    return {str(int(x)) for x in re.findall(r"\d+", t)}
