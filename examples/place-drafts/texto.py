"""Texto que ve el modelo y comprobación de citas literales."""

import re
import unicodedata
from datetime import date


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


MESES = (
    "january enero",
    "february febrero",
    "march marzo",
    "april abril",
    "may mayo",
    "june junio",
    "july julio",
    "august agosto",
    "september septiembre setiembre",
    "october octubre",
    "november noviembre",
    "december diciembre",
)


def con_meses(t):
    """El texto con el número de cada mes que nombra: «4 April» también dice 4/4."""
    # «may» en minúscula suele ser el verbo inglés.
    hay = set(re.findall(r"[a-z]+", (t or "").replace(" may ", " ").casefold()))
    return f"{t or ''} " + " ".join(
        str(n) for n, m in enumerate(MESES, 1) if hay & set(m.split())
    )


def tramo(q, t):
    """El trozo de página, copiado entero, que contiene las palabras de `q` en su orden y poco más. '' si no lo hay."""
    a = [w.casefold() for w in re.findall(r"\w+", q or "")]
    b = [(m[0].casefold(), m.start(), m.end()) for m in re.finditer(r"\w+", t)]
    if len(a) < 3:
        return ""
    for i, (w, ini, _) in enumerate(b):
        if w != a[0]:
            continue
        n = j = i
        for w2 in a:
            while j < len(b) and b[j][0] != w2 and b[j][1] - ini < 2 * len(q) + 40:
                j += 1
            if j >= len(b) or b[j][0] != w2:
                break
            n, j = j, j + 1
        else:
            if b[n][2] - ini <= 1.5 * len(q) + 30:
                return t[ini : b[n][2]]
    return ""


def normal(s):
    """Solo palabras, sin acentos ni puntuación."""
    s = unicodedata.normalize("NFKD", s.casefold())
    return re.sub(
        r"[\W_]+", " ", "".join(c for c in s if not unicodedata.combining(c))
    ).strip()


def del_lote(fecha, dia):
    """La página se leyó con el lote. Un día de margen admite cruzar la medianoche UTC."""
    try:
        a, b = date.fromisoformat((fecha or "")[:10]), date.fromisoformat(dia)
    except ValueError:
        return False
    return abs((a - b).days) <= 1


def exacta(q, t):
    if not q:
        return ""
    if q in t:
        return q

    # Acotar por caracteres visibles, comprobar el tramo entero y copiarlo de la página.
    def indice(s):
        return [(c.lower(), i) for i, c in enumerate(s) if c.isalnum() or c in "$€£¥%"]

    a, b = indice(q), indice(t)
    if not a:
        return ""
    patron = "".join(c for c, i in a)
    texto = "".join(c for c, i in b)
    n = texto.find(patron)
    while n >= 0:
        ini, fin = b[n][1], b[n + len(a) - 1][1] + 1
        for i in range(ini, max(-1, ini - 10), -1):
            for j in range(fin, min(len(t) + 1, fin + 10)):
                if norma(t[i:j]) == norma(q):
                    return t[i:j]
        n = texto.find(patron, n + 1)
    return ""


VACIAS = {
    "the",
    "of",
    "de",
    "del",
    "la",
    "le",
    "les",
    "los",
    "las",
    "el",
    "il",
    "lo",
    "i",
    "gli",
    "a",
    "da",
    "di",
    "du",
    "des",
    "der",
    "die",
    "das",
    "den",
    "dem",
    "und",
    "and",
    "et",
    "e",
    "y",
    "en",
    "in",
    "im",
    "am",
    "van",
    "het",
    "saint",
    "st",
    "san",
    "santa",
    "sankt",
}


def palabras(t):
    t = unicodedata.normalize("NFKD", t or "")
    t = (
        "".join(c for c in t if not unicodedata.combining(c))
        .casefold()
        .replace("ß", "ss")
    )
    return [w for w in re.findall(r"\w+", re.sub(r"['’]s\b", "", t)) if w not in VACIAS]


def casa(a, b):
    """El mismo nombre: iguales sin acentos, orden ni artículos, o todas las palabras de uno están en el otro."""
    x, y = set(palabras(a)), set(palabras(b))
    if not x or not y:
        return False
    return (
        x == y
        or (len(x) > 1 and x <= y)
        or (len(y) > 1 and y <= x)
        or "".join(palabras(a)) == "".join(palabras(b))
    )
