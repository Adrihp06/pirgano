from verifica import bloques, dato, frase

P = "# Museo\n\nAbierto de martes a domingo de 10:00 a 18:00 h.\n\n| Adultos | 12,50 € |\n\nLa torre, del siglo XVI, mide 1.200 pies.\n\n[…]\n\nTel. +1 202 555 0100. Hacia 1890 se amplió la **nave** norte."
h = lambda a, c, **k: dato(
    {"tema": "historia", "afirmacion": a, "cita": c, "fecha": "", **k}, "hecho", P
)
p = lambda c, v, e, ci, **k: dato(
    {
        "campo": c,
        "que": "",
        "valor": v,
        "valor_en": e,
        "cita": ci,
        "temporada": "",
        **k,
    },
    "practico",
    P,
)
bien = [
    h(
        "The 16th-century tower is 1,200 feet high.",
        "La torre, del siglo XVI, mide 1.200 pies.",
    ),
    h(
        "The north nave was extended around 1890.",
        "Hacia 1890 se amplió la nave norte.",
    ),
    p(
        "horario",
        "martes a domingo de 10:00 a 18:00 h",
        "Tuesday to Sunday, 10:00 to 18:00",
        "Abierto de martes a domingo de 10:00 a 18:00 h.",
    ),
    p("precio", "12,50 €", "€12.50", "Adultos | 12,50 €"),
    p("telefono", "+1 202 555 0100", "+1 202 555 0100", "Tel. +1 202 555 0100"),
]
mal = [
    h("The tower was built in 1550.", "La torre, del siglo XVI, mide 1.200 pies."),
    h("A tower of the town.", "La torre, del siglo XV, mide 1.200 pies."),
    h("Tower, extended nave.", "mide 1.200 pies. […] Tel. +1 202 555 0100"),
    h("Tower, extended nave.", "mide 1.200 pies. Tel. +1 202 555 0100"),
    p(
        "horario",
        "10:00 a 19:00",
        "10:00 to 19:00",
        "Abierto de martes a domingo de 10:00 a 18:00 h.",
    ),
    p(
        "horario",
        "10:00 a 18:00",
        "10 am to 6 pm",
        "Abierto de martes a domingo de 10:00 a 18:00 h.",
    ),
    p("precio", "12,50 €", "€15.50", "Adultos | 12,50 €"),
    p("precio", "12,50 €", "€12.50", "Adultos | 12,50 €", temporada="verano 2026"),
    dato({"tema": "historia"}, "hecho", P),
    dato("x", "hecho", P),
]
bien.append(
    p("horario", "6:00 / 18:00", "6:00-18:00", "| 12.1 | 6:00 | 18:00 |")
) if 0 else None
mal.append(
    p(
        "horario",
        "10:00 a 18:00",
        "today 10:00 to 18:00",
        "Abierto de martes a domingo de 10:00 a 18:00 h.",
    )
)
print("BIEN", bien)
print("MAL", mal)
assert not any(bien) and all(mal)
H = {
    "F1": {
        "afirmacion": "The 16th-century tower is 1,200 feet high.",
        "cita": "La torre, del siglo XVI, mide 1.200 pies.",
    }
}
f = lambda t, i=["F1"]: frase({"frase": t, "hechos": i}, H, ["Museo Rossi"])
ok = [f("The tower of the Museo Rossi dates from the 16th century.")]
ko = [
    f("The tower dates from 1520."),
    f("The tower was built by Bramante."),
    f("The stunning tower is tall."),
    f("A tower.", []),
    f("A tower.", ["F9"]),
]
print(ok, ko)
assert not any(ok) and all(ko)
assert bloques("the tower of the old town is here", "see the tower of the old town")
print("bien")
from verifica import mismas_cifras as mc

assert (
    mc(
        "In the seventeenth century, 1,200 men of World War II",
        "En el siglo XVII, 1.200 hombres de la Segunda Guerra Mundial",
    )
    and mc("the 16th century", "el siglo XVI")
    and not mc("In 1620", "En 1602")
    and not mc("A tower", "Una torre de 1620")
)
print("traducción bien")
Q = "Da Venerdì a Domenica: la mattina dalle ore 10:00 alle 12:30"
z = lambda q: dato(
    {
        "campo": "horario",
        "que": q,
        "valor": "dalle ore 10:00 alle 12:30",
        "valor_en": "10:00 to 12:30",
        "cita": Q,
        "temporada": "",
    },
    "practico",
    Q,
)
assert (
    z("morning")
    and not z("Friday to Sunday, morning")
    and mc("its original seventeenth-century wall", "su muro original del siglo XVII")
)
print("días bien")
from verifica import condicion

T = "Visitas para grupos de 1 a 20 personas. Hoy 9 - 14."
assert (
    condicion("grupos de 1 a 20 personas", "groups of 1 to 20 people", [], T) == ""
    and condicion("de 1 a 20 personas", "1 to 20", ["grupos de 1 a 20 personas"], T)
    == "repetida"
)
assert (
    condicion("Hoy 9 - 14", "Today 9 - 14", [], T)
    and condicion("de 2 a 20", "x", [], T)
    and condicion("de 1 a 20 personas", "1 to 30", [], T)
)
print("condiciones bien")
