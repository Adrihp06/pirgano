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

## Repetición tras las correcciones

20 lugares elegidos por el segundo revisor y 6 parejas equivocadas, dos rondas de
3 s alternadas con `main` (`2fc82f4`), con el DNS `192.168.1.1`. Se cuenta un
pasaje solo si da la calle del propio lugar, o un año o periodo suyo.

| Medida, 20 lugares | `main` | Esta rama |
|---|---:|---:|
| Lugares con pasaje útil | 5 y 5 | **8 y 8** |
| Facetas útiles, de 40 | 5 y 5 | 12 y 12 |
| Textos leídos | 20 y 19 | 25 y 24 |
| Citas verificadas, también en parejas | 0 | 0 |
| Mediana, ms | 1634 y 1710 | 1826 y 1771 |
| Tiempo interno máximo, ms | 2802 y 2803 | 2804 y 2801 |
| RSS mediana / máxima, MiB | 26,7 / 36,8 | 28,3 / 52,0 |

El revisor midió de 6 y 6 a 9 y 10 con otros términos de búsqueda en las facetas.
La pérdida de Winnipeg que vio él está corregida: véase «Piezas que se quedan».
En el Musée Fabre, «Construit en 1874» es de
un edificio anexo y no cuenta.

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
  con su año. Solo para dirección e historia se descartan bibliografías, filas de
  enlaces y tarjetas. Quien pide `sources` las sigue recibiendo.
- **Título.** Es el `<title>` del documento, no el de un icono ni la descripción.
- **Señales.** `place_signals` dice si el nombre coincide con el título o el H1, y
  cita el texto que nombra la ciudad. Véase
  [cómo leerlas](../../docs/PUBLIC_DOCUMENTS.md#judge-a-passage-with-its-signals).
- **Verificación.** Tras la ciudad solo se admiten nombres de zonas más amplias,
  como «Alcoy, provincia de Alicante». Una frase que diga que algo se trasladó a
  otro sitio deja la página sin verificar.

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

Esa versión anterior interpretaba frases con reglas gramaticales, y se retiró.

**El 0 vale para esas 224 frases, no en general.** Con otras 40 de una segunda
revisión:

| Versión | Falsas citadas, de 24 | Correctas citadas, de 16 |
|---|---:|---:|
| `main` (`2fc82f4`) | 6 | 9 |
| Primera entrega con señales | 5 | 2 |
| Esta | 5 | 6 |

Las 5 falsas afirman la ubicación y la desmienten en otro párrafo, como «Fue
pasto de las llamas en 1998». También salen en `main`. De las correctas que
`main` cita, se pierden 3 por lo que sigue a la ciudad, como «junto al río».
Distinguirlas de «según una leyenda» exigiría gramática.

## Avisos retirados

La entrega anterior no verificaba nada si la página decía «cerrado» o «traslado»
en cualquier sitio, y citaba ese texto como señal. Se retiró por estos datos:

- **No evitaba ninguna falsa medida.** Sin ese filtro siguen siendo 0 de 224.
- **Borraba citas correctas**, por ejemplo por «el jardín está cerrado».
- **No avisó de nada vigente.** Salió en 8 de las 25 páginas correctas del revisor
  y en 15 de mis rondas. Ninguna anunciaba un cierre o traslado en curso.
- La señal de otro lugar casi siempre citaba algo ajeno o equivocado.

Solo queda la detección de traslados que ya existía, aplicada a toda la página.
Es más simple que decidir de quién habla cada aviso, que exigiría gramática. **Un
cierre ya no impide la cita**: la ciudad sigue siendo cierta, pero el agente debe
leer la página antes de dar el lugar por abierto.

## Páginas hostiles

La entrega anterior tardaba un tiempo cuadrático en páginas de una sola línea, y
en un hilo que atiende otras peticiones. Cuatro lecturas simultáneas con
`serve`, plazo de 3 s y páginas de 256 KB, 1 MB y 4 MB:

| | `main` | Entrega anterior | Esta |
|---|---:|---:|---:|
| Lectura más lenta, s | 2,80 | 20,11 con 256 KB | 2,81 |
| `/health` más lento, ms | 20 | sin medir en 1 MB | 32 |
| Memoria máxima, MiB | 227 | sin medir | 223 y 305 |

El cálculo va ahora en un hilo aparte, con un permiso que dura lo que el trabajo:
las lecturas abandonadas no se acumulan sin límite.

**Plazo de 3 s.** El flujo se corta a los 2,80 s. El arranque y la salida del
proceso añaden 80 ms de mediana y llegaron a 550 ms con la máquina muy cargada,
así que una consulta puede pasar de 3 s vista desde fuera. La entrega anterior
sí rebasaba el plazo por dentro: hasta 6,0 s con 120 KB en una línea.

## Límites de las señales

- **`locality_text` vacía no prueba que la ciudad sea otra.** Pasó en 6 de 25
  páginas correctas del revisor. Tampoco al revés: un museo de Lima nombra Cusco.
- **Un pasaje puede ser de un vecino.** En una guía de viajes, la dirección puede
  ser de otro local de la misma página.

## Piezas que se quedan, y por qué

El segundo revisor propuso quitar cuatro piezas que no cambiaban nada en sus 32
páginas. Repetí la prueba quitando cada una sobre 38 páginas reales guardadas,
incluidas las suyas, y con las mismas facetas llamadas también `where` y `when`.

| Pieza | Al quitarla | Decisión |
|---|---|---|
| Preferir el pasaje que nombra el lugar | [Fondation Bemberg](https://www.fondation-bemberg.fr/visiter/acces) da las calles de cuatro estaciones de bicicletas. Pero en [Winnipeg](https://kids.kiddle.co/Winnipeg_Art_Gallery) mejora la historia | Solo para direcciones |
| Elegir la localidad al final | [Casa de las Conchas](https://en.wikipedia.org/wiki/Casa_de_las_Conchas) deja `when` sin respuesta. Con `address` y `history` no se nota, porque van antes por orden alfabético | Se queda |
| Título de la página | [Una página oficial](https://www.fondation-bemberg.fr/ressources) se rechaza como de otra entidad, y `name_in_title` dice `absent` en falso en las de Wikipedia | Se queda |
| Separar bloques | [Museo Sorolla](https://www.cntraveler.com/activities/madrid/museo-sorolla) recibe la dirección de un hotel | Se queda, con 37 líneas menos |

Tras el recorte, de las 38 páginas cambian dos pasajes: Winnipeg recupera la
historia del museo y Hallwyl da otro igual de útil.

## Lo que queda

- **El índice.** Es la mayor pérdida: contesta tarde o no conoce el lugar. En
  algunos solo devuelve hoteles.
- **Proceso caído con texto japonés.** Un párrafo de 2 MB sin espacios aborta en
  `rs-trafilatura`. Con `serve` cae el servicio entero. También pasa en `main`.
- **Traslados ajenos.** «El pintor se mudó a París» impide citar el museo. El
  pasaje sigue saliendo sin verificar.
- **Memoria.** Ocho páginas de 4,9 MB a la vez llegan a 2,4 GB; en `main`, 1,9 GB.
- **Bucles dentro de un sitio.** Hasta 7 peticiones antes de agotar el plazo.
- **Bibliografías con URL propias.** `history: ["founded"]` no las devuelve.
- **Páginas propias pobres.** Varias portadas oficiales no dan dirección ni fecha
  en su texto.
- **«Downtown» y similares.** «Is located in downtown Fredericton» sale como
  conflicto de localidad. Ya ocurría en `99aba9e`.

## Comprobaciones

Pasan 598 pruebas del repositorio y la evaluación congelada. Los 14 modos de
`locality-replay.py` pasan con la etiqueta por defecto, `current`, que en el modo
principal son 103 comprobaciones. **Antes afirmé que pasaban los 13
modos, y era falso:** usé otra etiqueta, que se saltaba 67 de las 103, y una de
ellas fallaba. El guion avisa ahora cuando se salta comprobaciones.

`CLAIMS` repite las 224 frases. `SERVE` lee páginas hostiles mientras consulta
`/health`.
