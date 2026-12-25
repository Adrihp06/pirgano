"""Pasos 4 y 6, la parte sin IA: citas literales, valores dentro de la cita y frases sin apoyo."""

import re
import unicodedata

from texto import cifras, literal, norma

TEMAS = {
    "estado",
    "identidad",
    "historia",
    "arquitectura",
    "aforo",
    "altura",
    "visita",
    "uso",
    "contexto",
    "practico",
}
CAMPOS = {"horario", "precio", "direccion", "telefono", "reserva"}
_V = {"I": 1, "V": 5, "X": 10, "L": 50, "C": 100, "D": 500, "M": 1000}


def romanos(t):
    s = set()
    for r in re.findall(
        r"\b[IVXLCDM]{2,}\b|(?<=siglo )[IVX]\b|(?<=secolo )[IVX]\b|(?<=século )[IVX]\b",
        t or "",
    ):
        n = (
            sum(-_V[a] if _V[a] < _V[b] else _V[a] for a, b in zip(r, r[1:]))
            + _V[r[-1]]
        )
        s.add(str(n))
    return s


def _faltan(texto, *fuentes):
    hay = set().union(*(cifras(f) | romanos(f) for f in fuentes)) if fuentes else set()
    return sorted(cifras(texto) - hay)


def dentro(v, cita):
    """El valor está en la cita: seguido, o con todas sus palabras y cifras en el mismo orden (celdas de una tabla, saltos de línea)."""
    if norma(v) in norma(cita):
        return True
    q = iter(re.findall(r"\w+", norma(cita)))
    return all(p in q for p in re.findall(r"\w+", norma(v)))


DIAS = r"(?i)\b(?:mon|tues|wednes|thurs|fri|satur|sun)days?\b|\b(?:lunes|martes|mi[ée]rcoles|jueves|viernes|s[áa]bados?|domingos?|lun[eé]d[iì]|marted[iì]|mercoled[iì]|gioved[iì]|venerd[iì]|sabato|domenica|lundi|mardi|mercredi|jeudi|vendredi|samedi|dimanche|montag|dienstag|mittwoch|donnerstag|freitag|samstag|sonntag|segunda|ter[çc]a|quarta|quinta|sexta|dilluns|dimarts|dimecres|dijous|divendres|dissabte|diumenges?|maandag|dinsdag|woensdag|donderdag|vrijdag|zaterdag|zondag)|[月火水木金土日]曜|平日|土日"
DIAS_EN = r"(?i)\b(?:mon|tue|wed|thu|fri|sat|sun)[a-z]*\b|daily|every day|weekday|weekend|holiday"
UN_DIA = r"(?i)\b(today|tomorrow|tonight|yesterday|this (?:week|weekend|month))\b"


def dato(d, clase, pagina, titulo=""):
    """Motivo de rechazo o ''. `pagina` es el texto que vio el modelo."""
    if not isinstance(d, dict) or not all(isinstance(v, str) for v in d.values()):
        return "formato"
    cita = d.get("cita") or ""
    if re.search(
        UN_DIA, " ".join(d.get(k) or "" for k in ("afirmacion", "que", "valor_en"))
    ):
        return "solo vale para un día"
    if "[…]" in cita:
        return "la cita salta un hueco"
    if not literal(cita, pagina, titulo):
        return "la cita no es literal"
    if len(cita) > 600:
        return "cita demasiado larga"
    if clase == "hecho":
        if d.get("tema") not in TEMAS:
            return "tema desconocido"
        if len(cita) < (8 if re.search(r"[\u3040-\u9fff\uac00-\ud7af]", cita) else 20):
            return "cita demasiado corta"
        if len(d.get("afirmacion") or "") < 10:
            return "sin afirmación"
        f = _faltan(d["afirmacion"], cita)
        if f:
            return "cifra que no está en la cita: " + ", ".join(f)
    else:
        if d.get("campo") not in CAMPOS:
            return "campo desconocido"
        v = d.get("valor") or ""
        if not v or not dentro(v, cita):
            return "el valor no está en la cita"
        f = [] if d["campo"] == "direccion" else _faltan(d.get("valor_en"), v)
        if f:
            return "valor_en cambia cifras: " + ", ".join(f)
        f = _faltan(d.get("que"), cita, titulo, d.get("temporada"))
        if f:
            return "cifra de «que» fuera de la cita: " + ", ".join(f)
        if (
            d["campo"] == "telefono"
            and len(re.sub(r"\D", "", unicodedata.normalize("NFKC", v))) < 6
        ):
            return "no es un teléfono"
        if (
            d["campo"] == "precio"
            and not cifras(v)
            and not re.search(
                r"(?i)free|gratis|gratuit|grat[iu]|frei|kostenlos|無料|무료|免费|zdarma|bezp|ilmai|fri\b|δωρε|бесплат|ücretsiz|besplat|brezpla",
                v,
            )
        ):
            return "precio sin cifra"
        if (
            d["campo"] == "horario"
            and cifras(v)
            and re.search(DIAS, cita)
            and not re.search(DIAS_EN, f"{d.get('que')} {d.get('valor_en')}")
        ):
            return "el horario no dice los días y la cita sí"
        if (
            d["campo"] == "horario"
            and not cifras(v)
            and not re.search(
                r"(?i)open|abiert|apert|ouvert|geöffnet|offen|abert|obert|clos|cerrad|chius|ferm|geschlossen|geopend|gesloten|24|open|åp|öpp|åbe|otev|zav|定休|休|無休|always|siempre|sempre|toujours",
                v,
            )
        ):
            return "horario sin horas"
    for k in ("fecha", "temporada"):
        if d.get(k) and not literal(d[k], pagina, titulo):
            return f"{k} no literal"
    return ""


def condicion(q, e, puestas, *textos):
    """'' si la condición vale y es nueva; 'repetida' si ya está; si no, el motivo por el que tumba el dato."""
    if not e or not literal(q, *textos):
        return "condición no literal"
    if len(q) > 450:
        return "condición demasiado larga"
    if _faltan(e, q):
        return "la condición cambia cifras"
    if re.search(UN_DIA, e):
        return "solo vale para un día"
    return (
        "repetida"
        if any(norma(q) in norma(p) or norma(p) in norma(q) for p in puestas)
        else ""
    )


def _pelado(t):
    t = unicodedata.normalize("NFKD", t or "")
    return "".join(c for c in t if not unicodedata.combining(c)).casefold()


ELOGIOS = r"(?i)\b(stunning|unique|magical|must-see|must-visit|worth(?:while| a| the| visiting)?|breathtaking|iconic|perfect|ideal|beautiful|impressive|remarkable|spectacular|popular|charming|picturesque|famous|renowned|unforgettable|hidden gem|appeals?|well suited|rewards?)\b"
_COMUN = {
    "the",
    "a",
    "an",
    "it",
    "its",
    "in",
    "on",
    "at",
    "from",
    "and",
    "or",
    "of",
    "to",
    "by",
    "for",
    "with",
    "during",
    "since",
    "after",
    "before",
    "between",
    "under",
    "inside",
    "outside",
    "visitors",
    "visitor",
    "today",
    "there",
    "this",
    "that",
    "these",
    "those",
    "one",
    "two",
    "three",
    "both",
    "each",
    "as",
    "his",
    "her",
    "their",
    "he",
    "she",
    "they",
}


def frase(f, hechos, nombres):
    """Reparos de una frase del borrador: lista vacía si todo sale de los datos que cita."""
    r, t = [], f.get("frase") or ""
    ids = f.get("hechos") or []
    malos = [i for i in ids if i not in hechos]
    if malos or not ids:
        r.append(
            "sin dato que la apoye"
            if not ids
            else "dato inexistente: " + ", ".join(map(str, malos))
        )
    apoyo = [
        hechos[i]["afirmacion"]
        + " "
        + (
            " ".join(z["apoyo"] for z in hechos[i].get("respaldo", []))
            if hechos[i].get("reducido")
            else hechos[i]["cita"]
        )
        for i in ids
        if i in hechos
    ]
    x = _faltan(t, *apoyo, *nombres)
    if x:
        r.append("cifra sin apoyo: " + ", ".join(x))
    base = _pelado(" ".join(apoyo + list(nombres)))
    prop = [
        w
        for w in re.findall(r"(?<![.!?:] )(?<!^)\b([A-ZÀ-Þ][\w'’-]+)", t)
        if _pelado(w) not in _COMUN
    ]
    prop = [w for w in prop if _pelado(re.sub(r"['’]s$", "", w)) not in base]
    if prop:
        r.append("nombre que no está en sus datos: " + ", ".join(dict.fromkeys(prop)))
    if re.search(
        r"(?i)\b(according to the (text|page|source|website|evidence)|the (page|text|source|website) (says|states|gives|notes)|a notice)\b",
        t,
    ):
        r.append("habla de la fuente, no del lugar")
    e = [w for w in re.findall(ELOGIOS, t) if _pelado(w) not in base]
    if e:
        r.append("elogio sin dato: " + ", ".join(e))
    return r


def bloques(res, por):
    r = []
    if len(res) >= 600:
        r.append(f"resumen de {len(res)} caracteres")
    if len(por) >= 500:
        r.append(f"por_que_ir de {len(por)} caracteres")
    p = lambda t: re.findall(r"[\w'’-]+", t.casefold())
    a, b = p(res), p(por)
    g = {tuple(a[i : i + 5]) for i in range(len(a) - 4)}
    rep = next(
        (" ".join(b[i : i + 5]) for i in range(len(b) - 4) if tuple(b[i : i + 5]) in g),
        None,
    )
    if rep:
        r.append("repetido en los dos bloques: " + rep)
    return r


_ORD = dict(
    zip(
        [
            "first",
            "second",
            "third",
            "fourth",
            "fifth",
            "sixth",
            "seventh",
            "eighth",
            "ninth",
            "tenth",
            "eleventh",
            "twelfth",
            "thirteenth",
            "fourteenth",
            "fifteenth",
            "sixteenth",
            "seventeenth",
            "eighteenth",
            "nineteenth",
            "twentieth",
            "twenty-first",
        ],
        range(1, 22),
    )
)


def valores(t):
    return cifras(t) | romanos(t)


def mismas_cifras(en, es):
    """La traducción conserva las cifras. Los siglos pueden pasar a romanos, y «World War II» a «Segunda Guerra Mundial»."""
    q = lambda t: re.sub(r"\b(World War|Guerra Mundial) I{1,2}\b|\bWWI{1,2}\b", "", t)
    a, b = q(en), q(es)
    ord_ = {
        str(_ORD[w]) for w in re.findall(r"twenty-first|[a-z]+", a.lower()) if w in _ORD
    }
    x, y = cifras(a) | romanos(a), cifras(b) | romanos(b)
    return x <= y <= x | ord_
