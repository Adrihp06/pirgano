# Pasajes que responden y señales para juzgarlos

En 20 lugares nuevos, los que muestran un pasaje que responde a una faceta
pedida (dirección o historia) pasan de **5 y 6 a 9 y 11** en dos rondas de
3 s. **Ninguno de esos pasajes sale como cita verificada**: el agente los juzga
con unas señales literales que acompañan a la página. La latencia no mejora.

## Lugares con un pasaje útil

20 lugares y 4 parejas con una ciudad equivocada, [fijados antes de
consultar](fixtures/verification-sample.json). Se compara `99aba9e` con esta
rama antes de integrar `main`. Binarios release alternados, caché nueva, dos
documentos, cuatro segundos entre consultas. Leí a mano cada pasaje.

| Medida, 20 lugares | 3 s antes | 3 s después | 15 s antes | 15 s después |
|---|---:|---:|---:|---:|
| Rondas | 2 | 2 | 1 | 1 |
| **Lugares con pasaje útil, por ronda** | 5 y 6 | **9 y 11** | 6 | **10** |
| Facetas pedidas respondidas, de 40 | 6 y 7 | 12 y 15 | 7 | 14 |
| Textos leídos, total | 33 | 42 | 16 | 23 |
| Consultas sin candidatos | 2 de 40 | 6 de 40 | 1 de 20 | 2 de 20 |
| Citas verificadas de facetas pedidas | 0 | 0 | 0 | 0 |
| Citas de la localidad automática | 0 | 0 | 0 | 0 |
| Mediana / máximo, ms | 1507 / 2635 | 1567 / 2866 | 1395 / 2521 | 1667 / 3931 |
| RSS mediana, MiB | 26,3 | 27,3 | 26,2 | 27,1 |

Las consultas sin candidatos dependen del índice, que no contestó a tiempo. No
las causa este cambio, y en estas rondas le perjudicaron más a él.

Tras integrar `main` repetí una ronda de 3 s sobre los mismos lugares: 6 antes
y 9 después, de 19 medidos. No es una validación nueva, porque los lugares ya
estaban vistos. `main` sin esta rama leyó los mismos textos que `99aba9e`.

Todas las rondas usaron el DNS del router, no el que tenía entonces el servidor.

## El DNS no era la causa principal

El servidor resolvía nombres en 8 s. Comparé `99aba9e` con ese DNS y con uno
sano, alternando, en los 20 lugares de la revisión independiente, dos veces.

| Medida, 40 consultas por DNS | DNS averiado | DNS sano |
|---|---:|---:|
| Consultas sin candidatos | 5 | 5 |
| Textos leídos | 32 | 38 |
| Pasajes | 42 | 51 |
| Robots no disponible | 14 | 13 |
| Redirecciones | 15 | 13 |
| Mediana, ms | 1535 | 1447 |

Explica unos pocos textos. Diez de los trece fallos de robots eran otra cosa:
el índice daba una dirección `http://` y el sitio respondía con una redirección.

## Qué cambia

- **Redirecciones del mismo sitio.** En modo público se sigue el paso a HTTPS o a
  `www.`, también el de robots.txt, repitiendo DNS, SSRF, robots y ritmo en cada
  salto. Nunca se vuelve a HTTP ni se cambia de sitio.
- **Una lectura sin página deja su hueco** a otro sitio, una sola vez.
- **Dominio propio.** Se reconoce aunque abrevie el nombre, y se elige antes su
  página para visitantes que la tienda o el buscador.
- **Pasajes.** Se prefiere una calle con número, una fila de ubicación o un hecho
  con su año. No se ofrecen bibliografías, filas de enlaces ni tarjetas.
- **Título.** Es el `<title>` del documento, no el de un icono ni la descripción.
- **Señales.** `place_signals` dice si el nombre coincide con el título o el H1, y
  cita el texto que nombra la ciudad, otro lugar o un cambio. Son unos 40 tokens
  por página. Véase [cómo leerlas](../../docs/PUBLIC_DOCUMENTS.md#judge-a-passage-with-its-signals).
- **Verificación más estricta** que en `99aba9e`. Un aviso de traslado o cierre en
  cualquier parte del texto leído deja todo sin verificar.

Se conservan de la versión anterior la separación de párrafos, la prioridad de
las facetas pedidas, las etiquetas repetidas en tablas y el análisis único.

## Citas falsas

Una revisión independiente escribió [224 frases engañosas](fixtures/misleading-claims.json).
Servidas como páginas al binario:

| Versión | Citadas por error |
|---|---:|
| `99aba9e` | 6 |
| Versión anterior de esta rama | 57 |
| Esta | 0 |

Esa versión anterior interpretaba frases con reglas gramaticales. Se retiró:
`document_locality.rs` crece ahora 55 líneas sobre `99aba9e`, en vez de 2047. A
cambio, la cita automática de localidad casi nunca aparece.

## Límites de las señales

- **Una lista vacía no prueba nada.** En 34 de las 224 frases aparece otro lugar o
  un cambio. De las 36 con ciudad o sujeto equivocado, solo en 6. Las demás hay
  que leerlas, como «al norte de Alcoy».
- **Son literales, no pertinentes.** Una puede hablar de otra cosa: «He relocated
  to Paris» trata de un coleccionista.
- **Un pasaje puede ser de un vecino.** En una guía de viajes, la dirección puede
  ser de otro local de la misma página.
- **Parejas equivocadas.** De las 4, se leyó una página en 2. En ambas
  `locality_text` quedó vacío, que es la señal útil. La otra ciudad no se citó.

## Lo que queda

- **El índice.** Es la mayor pérdida: contesta tarde o no conoce el lugar. En
  algunos solo devuelve hoteles.
- **Páginas propias pobres.** Varias portadas oficiales no dan dirección ni fecha
  en su texto.
- **«Downtown» y similares.** «Is located in downtown Fredericton» sale como
  conflicto de localidad. Ya ocurría en `99aba9e`.

## Comprobaciones

Pasan 595 pruebas del repositorio, la evaluación congelada y los 13 modos de
`locality-replay.py`. El modo `CLAIMS` es el de las 224 frases.
