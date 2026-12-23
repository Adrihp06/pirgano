# Selección de Places sin facetas frente a e6fbcaa

## Cobertura y orden sobre candidatos congelados

De las 26 consultas independientes del [ensayo anterior](adaptive-replay.md),
18 devolvieron candidatos. Se reprodujeron sus URL, títulos y fragmentos
deduplicados en el índice HTTPS simulado de una red aislada. Ambos binarios
recibieron el mismo nombre y localidad sin facetas. Los enlaces descubiertos
después de descargar una página se excluyeron del índice. Las respuestas de
la segunda búsqueda simulada reutilizan los mismos resultados. El ensayo
mide orden, sin conectar con publicadores ni medir la cobertura de Internet.
No es una evaluación ciega. Estos ejemplos también sirvieron para el diagnóstico.

La tabla usa posiciones de la captura original. Las dos columnas centrales
indican las páginas elegidas en orden. La última identifica el dominio que
parece propio del lugar por nombre, título y contexto, sin acreditar titularidad.
Se cuentan portadas y páginas internas del lugar. Se excluyen del recuento
de dominios propios los directorios, socios, páginas de error, agregadores y
casos ambiguos. Una guía independiente puede resultar útil aun sin ser propia.

| Consulta | e6fbcaa | Actual | Dominio probable en candidatos |
|---|---|---|---|
| Bletchley Park | 1 | 1 | — |
| The Postal Museum | 1, 2 | 10, 1 | postalmuseum.org |
| Casa Batlló | 1, 4 | 4, 8 | casabatllo.es |
| Jane Austen’s House | 2, 3 | 2, 3 | janeaustens.house |
| Beamish Museum | 1, 2 | 1, 2 | — |
| National Coal Mining Museum | 1, 2 | 1 | ncm.org.uk |
| Hepworth Wakefield | 2, 3 | 2, 4 | hepworthwakefield.org |
| Royal Botanic Garden Edinburgh | 1, 2 | 2, 4 | rbge.org.uk |
| Royal Yacht Britannia | 1, 2 | 2 | royalyachtbritannia.co.uk |
| San Diego Zoo | 1, 4 | 6, 1 | Página de error |
| Georgia Aquarium | 1, 2 | 9, 2 | georgiaaquarium.org |
| Chester Zoo | 1, 4 | 1, 5 | — |
| Seattle Aquarium | 1, 2 | 1, 4 | — |
| Science World | 1, 2 | 12, 3 | scienceworld.ca |
| National Library of Wales | 1 | 1 | — |
| Vancouver Aquarium | 1 | 1 | — |
| Tate Modern | 1, 2 | 1, 5 | — |
| Alhambra | 2, 3 | 1, 3 | alhambra.org, página especializada |

La última fila identifica una página especializada sin comprobar la relación
con la administración del monumento. Si se excluye esa fila hay nueve casos
con un dominio propio probable. Se seleccionaba en cinco y ahora en siete.
El primer puesto pasa de uno a siete. Se evita el homónimo postal como
segunda elección. Se pierden dos dominios probables, el de Jane Austen’s House y el del museo minero. El segundo pierde frente a una noticia porque el dominio abreviado y el título no acreditan la localidad. Un nombre
y una ciudad en un titular favorecían noticias y etiquetas. Ahora también
cuentan el propósito, la coincidencia del dominio y la brevedad del título.
Las réplicas regionales se agrupan por marca y ruta normalizada. Las señales
de dominio son aproximaciones y pueden agrupar entidades independientes.

## Controles de extremo a extremo aislados

Ejecutar en Linux con el script actual, usando `prior` para el binario
e6fbcaa y `result` para el nuevo. Índice y publicadores de prueba, HTTP
y cliente CLI reales, sin salida exterior.

```sh
PIRGANO_FIXTURE_SELECTION=1 PIRGANO_FIXTURE_BUILD=result PIRGANO_FIXTURE_BIN=target/debug/pirgano \
  unshare --user --map-current-user --net --mount --propagation private --keep-caps \
  sh -ec 'ip link set lo up && python3 examples/places-documents/locality-replay.py'
```

Diez controles sin facetas. Se pasó de siete a ocho citas aceptadas por el
verificador en cuerpos ficticios. El enlace de visita en inglés y en español
recuperó una página interna, con abstención al limitar la consulta a una plaza
o tener ya evidencia. Una búsqueda concentrada en noticias dio paso a una
segunda consulta que encontró la portada y permitió seguir el enlace. El
intervalo habitual del proveedor de 1500 ms no cabía en el segundo inicial.
El nuevo límite de descubrimiento alternativo reserva el último tercio de
los 3000 ms para contenido. El control de réplicas dejó una plaza a otro
publicador. Se comprueban etiquetas, páginas de error y homónimos con y sin una opción local.
Las palabras de orientación solo seleccionan enlaces. Se mantiene la misma
verificación del texto y no se introducen facetas en la respuesta.

## Internet sin URL inicial

Cinco rondas independientes con [configuración pública](public.toml), sin
catálogos ni Chromium, excluyendo los dos dominios con rechazos anteriores.
Se usaron consultas distintas para evitar repetir accesos. Las rondas no
son una comparación causal. La revisión de utilidad distingue una página
con datos del lugar de una ficha respaldada por citas verificadas.

En las cinco rondas hubo 27 consultas, 25 intentos de GET de contenido,
16 cuerpos con texto, 14 pasajes candidatos, cero citas verificadas y cero
fichas con respaldo editorial. En la última ronda, tras ajustar el margen de
salida, hubo tres consultas y un texto. Se muestran latencias internas en ms,
texto en caracteres, estado de robots separado del GET y resultados del
índice antes de deduplicar, incluidos los de una consulta alternativa.

Revisión manual de los 16 cuerpos, contando como útil una descripción,
ubicación, horario o dato histórico de la entidad. No se validó la exactitud
de esos datos.

- Doce contenían información aprovechable. Fueron el registro de Birmingham,
  el horario del Oceanogràfic, la guía de Kew, las dos páginas de Chicago,
  la guía de La Pedrera, las dos de la National Portrait Gallery, la ficha
  infantil de Melbourne, la localización del museo de Copenhague, la
  descripción de archivo del Lincoln Memorial y la tabla del museo de Exeter.
- Cuatro trataban de taxonomía animal, otro jardín botánico, una recopilación
  de noticias y una oferta de excursión. La clasificación de utilidad es
  manual y no incluye las páginas bloqueadas.
- En la ronda inicial la página sobre animales llevó al horario de actividades
  del acuario sin solicitar facetas. La segunda búsqueda real en Copenhague
  aportó una ficha de ubicación. El control de ambigüedad posterior impide
  seleccionar también el museo de Kabul en la reproducción de esa lista.
  Todavía puede elegir una pieza de colección que menciona la ciudad y el
  museo. La última ronda recuperó una tabla con ubicación y año de fundación
  en Exeter, pero no se verificó la atribución del pasaje.
- Los GET no siguieron redirecciones. En versiones intermedias el trabajo
  asíncrono venció alrededor de los 3000 ms, pero el cierre de la CLI llegó
  a 4693 ms. El comando de una sola ejecución ya no espera al analizador
  bloqueante al salir y el flujo público reserva 200 ms de margen. Con
  `PIRGANO_FIXTURE_LOAD=1` en lugar de la variable de selección, un cuerpo
  sintético de 38 000 párrafos superó los ocho segundos de espera de la
  prueba anterior. La nueva CLI devolvió el vencimiento en 2827 ms.
  El margen no garantiza un tiempo de pared bajo saturación.

### Exploración inicial

| Lugar y tiempo (ms) | Índice | URL seleccionada o comprobada | Robots | GET | HTTP | Caracteres | Pasajes sin verificar | Citas | Decisión |
|---|---:|---|---|---:|---|---:|---:|---:|---|
| National Maritime Museum · 1002 | 0 | — | — | 0 | — | 0 | 0 | 0 | deadline |
| Birmingham Museum and Art Gallery · 2895 | 15 | `http://www.birminghammuseums.org.uk/bmag` | 301 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |
| Birmingham Museum and Art Gallery · 2895 | 15 | `https://www.wikidata.org/wiki/Q1799857` | 200 parsed | 1 | 200 | 3177 | 1 | 0 | locality_unconfirmed |
| National Gallery of Ireland · 580 | 0 | — | — | 0 | — | 0 | 0 | 0 | no_eligible_publisher |
| Oceanogràfic · 1775 | 9 | `https://www.oceanografic.org/cordados/` | 200 parsed | 1 | 200 | 2369 | 1 | 0 | locality_unconfirmed |
| Oceanogràfic · 1775 | 9 | `https://www.oceanografic.org/planifica-tu-visita/hoy-en-el-acuario/` (interna) | cached | 1 | 200 | 2776 | 0 | 0 | locality_unconfirmed |
| Royal Ontario Museum · 686 | 15 | `http://www.travelblog.org/Photos/10583152` | 307 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |
| Royal Ontario Museum · 686 | 15 | `http://www.rom.on.ca/` | 301 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |
| Kew Gardens · 3000 | 15 | `https://en.wikipedia.org/wiki/Kew_Gardens_station_(London)` | 200 parsed | 1 | 200 | 0 | 0 | 0 | timeout |
| Kew Gardens · 3000 | 15 | `https://www.britainexpress.com/London/kew.htm` | 200 parsed | 1 | 200 | 4410 | 1 | 0 | locality_unconfirmed |

Totales de la ronda. 6 consultas, 69 resultados, 8 selecciones, 5 GET, 5 respuestas, 4 textos, 3 pasajes, 0 citas, 0 campos, 128 enlaces, 1 interno.

### Búsqueda alternativa

| Lugar y tiempo (ms) | Índice | URL seleccionada o comprobada | Robots | GET | HTTP | Caracteres | Pasajes sin verificar | Citas | Decisión |
|---|---:|---|---|---:|---|---:|---:|---:|---|
| Art Institute of Chicago · 2787 | 15 | `https://en.wikipedia.org/wiki/Art_Institute_of_Chicago` | 200 parsed | 1 | 200 | 4386 | 1 | 0 | locality_unconfirmed |
| Art Institute of Chicago · 2787 | 15 | `https://publicdomainreview.org/collections/source/art-institute-chicago/` | 404 absent | 1 | 200 | 1877 | 1 | 0 | locality_unconfirmed |
| La Pedrera · 1064 | 11 | `https://www.whatbarcelona.com/la-pedrera.html` | 200 parsed | 1 | 200 | 2165 | 1 | 0 | locality_unconfirmed |
| La Pedrera · 1064 | 11 | `https://www.femturisme.cat/en/establishments/la-pedrera` | 301 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |
| National Portrait Gallery · 3003 | 15 | `https://artsandculture.google.com/entity/m02mv8x` | 200 parsed | 1 | 200 | 1155 | 1 | 0 | locality_unconfirmed |
| National Portrait Gallery · 3003 | 15 | `https://www.wikidata.org/wiki/Q238587` | 200 parsed | 1 | 200 | 997 | 1 | 0 | locality_unconfirmed |
| Museum of Liverpool · 554 | 15 | `http://www.archdaily.com/151034/museum-of-liverpool-3xn/` | 301 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |
| Jardín Botánico · 3001 | 15 | `http://botanicoalcala.es/` | 200 parsed | 1 | — | 0 | 0 | 0 | timeout |
| Jardín Botánico · 3001 | 15 | `http://jbl.ucr.ac.cr/` | 200 parsed | 1 | 200 | 1553 | 0 | 0 | locality_unconfirmed |
| Melbourne Zoo · 1920 | 15 | `https://kids.kiddle.co/Melbourne_Zoo` | 200 parsed | 1 | 200 | 4553 | 1 | 0 | locality_unconfirmed |
| Melbourne Zoo · 1920 | 15 | `http://www.gizmodo.com.au/2016/02/melbourne-zoos-orangutans-are-playing-videogames/` | 301 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |

Totales de la ronda. 6 consultas, 86 resultados, 11 selecciones, 8 GET, 7 respuestas, 7 textos, 6 pasajes, 0 citas, 0 campos, 216 enlaces, 0 internos.

### Detección de ambigüedad

| Lugar y tiempo (ms) | Índice | URL seleccionada o comprobada | Robots | GET | HTTP | Caracteres | Pasajes sin verificar | Citas | Decisión |
|---|---:|---|---|---:|---|---:|---:|---:|---|
| Museum of Contemporary Art · 801 | 15 | `http://artnews.org/mcasydney` | 301 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |
| Museum of Contemporary Art · 801 | 15 | `http://en.wikipedia.org/wiki/MuHKA` | 301 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |
| Palau de la Música Catalana · 884 | 9 | `http://www.palaumusica.org/` | 301 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |
| Palau de la Música Catalana · 884 | 9 | `https://www.lonelyplanet.com/pois/1137253` | 200 parsed | 1 | 301 | 0 | 0 | 0 | redirect_policy |
| National Museum · 2511 | 30 | `https://vici.org/vici/18264` | 200 parsed | 1 | 200 | 1142 | 1 | 0 | locality_unconfirmed |
| National Museum · 2511 | 30 | `http://en.wikipedia.org/wiki/Kabul_Museum` | 301 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |
| Belfast Zoo · 991 | 15 | `http://www.belfastzoo.co.uk/` | 302 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |
| Belfast Zoo · 991 | 15 | `https://www.belfastcity.gov.uk/Zoo/Map` | 404 absent | 1 | 301 | 0 | 0 | 0 | redirect_policy |

Totales de la ronda. 4 consultas, 69 resultados, 8 selecciones, 3 GET, 3 respuestas, 1 texto, 1 pasaje, 0 citas, 0 campos, 25 enlaces, 0 internos.

### Filtro de homónimos por candidato

| Lugar y tiempo (ms) | Índice | URL seleccionada o comprobada | Robots | GET | HTTP | Caracteres | Pasajes sin verificar | Citas | Decisión |
|---|---:|---|---|---:|---|---:|---:|---:|---|
| Powerhouse Museum · 1261 | 15 | `https://sydneydesign.maas.museum/` | 308 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |
| Powerhouse Museum · 1261 | 15 | `http://www.sydneyobservatory.com.au/` | 308 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |
| Museu Picasso · 2499 | 15 | `https://museupicassobcn.cat/` | 200 invalid_policy | 0 | — | 0 | 0 | 0 | robots_unavailable |
| Museu Picasso · 2499 | 15 | `http://dbpedia.org/resource/Museu_Picasso` | 303 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |
| Ny Carlsberg Glyptotek · 1001 | 0 | — | — | 0 | — | 0 | 0 | 0 | deadline |
| Ulster Museum · 1001 | 0 | — | — | 0 | — | 0 | 0 | 0 | deadline |
| Empire State Building · 1869 | 15 | `https://www.theguardian.com/travel/empirestate` | 200 parsed | 1 | 200 | 4676 | 1 | 0 | locality_unconfirmed |
| Empire State Building · 1869 | 15 | `https://www.airbnb.com/experiences/6754944` | 200 parsed | 1 | 200 | 3620 | 1 | 0 | locality_unconfirmed |
| Golden Gate Bridge · 3002 | 15 | `http://www.ohwy.com/ca/g/golgatbr.htm` |  timeout | 0 | — | 0 | 0 | 0 | timeout |
| Golden Gate Bridge · 3002 | 15 | `https://en.wikipedia.org/wiki/Doyle_Drive` | 200 parsed | 1 | 200 | 0 | 0 | 0 | timeout |
| Guggenheim Museum · 3001 | 15 | `https://nypost.com/tag/guggenheim-museum/` | 200 parsed | 1 | 200 | 0 | 0 | 0 | timeout |
| Lincoln Memorial · 3001 | 15 | `https://www.trumanlibrary.gov/photograph-records/58-500` | 404 absent | 1 | 200 | 905 | 1 | 0 | locality_unconfirmed |
| Lincoln Memorial · 3001 | 15 | `https://www.snopes.com/tag/lincoln_memorial_reflecting_pool/` | 200 parsed | 1 | 200 | 0 | 0 | 0 | timeout |

Totales de la ronda. 8 consultas, 90 resultados, 11 selecciones, 6 GET, 6 respuestas, 3 textos, 3 pasajes, 0 citas, 0 campos, 49 enlaces, 0 internos.

### Versión publicada con margen de salida

| Lugar y tiempo (ms) | Índice | URL seleccionada o comprobada | Robots | GET | HTTP | Caracteres | Pasajes sin verificar | Citas | Decisión |
|---|---:|---|---|---:|---|---:|---:|---:|---|
| Statue of Liberty · 744 | 15 | `http://bit.ly/2qIUJyp` | 200 parsed | 1 | 301 | 0 | 0 | 0 | redirect_policy |
| Statue of Liberty · 744 | 15 | `http://www.nyc.com/arts__attractions/statue_of_liberty.1335/` | 301 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |
| Basilica de la Sagrada Familia · 934 | 0 | — | — | 0 | — | 0 | 0 | 0 | deadline |
| Royal Albert Memorial Museum · 2008 | 6 | `http://rammuseum.org.uk/` | 200 parsed | 1 | 301 | 0 | 0 | 0 | redirect_policy |
| Royal Albert Memorial Museum · 2008 | 6 | `https://en.wikipedia.org/wiki/RAMM` | 200 parsed | 1 | 200 | 4708 | 1 | 0 | locality_unconfirmed |

Totales de la ronda. 3 consultas, 21 resultados, 4 selecciones, 3 GET, 3 respuestas, 1 texto, 1 pasaje, 0 citas, 0 campos, 32 enlaces, 0 internos.
