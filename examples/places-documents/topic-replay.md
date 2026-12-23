# Selección de páginas y pasajes de Places

Se comparó `46bd4df` con dos cambios. El selector favorece un segmento del título o el último componente de la ruta que identifique al lugar. Distingue la raíz del dominio de los subdominios y prefiere enlaces internos a secciones frente a noticias y listas. La búsqueda alternativa existente se activa también con tres o más resultados débiles de varios editores. Se mantienen los plazos, los permisos y la verificación.

El extractor admite modificadores adverbiales y complementos breves junto al evento. Exige una construcción temporal en prosa y descarta cantidades sin marcador temporal y duraciones con unidades. Si no encuentra historia, puede conservar una definición con sujeto propio. Son pasajes sin verificar. No aportan citas ni validan la localidad.

## Listas idénticas y selección simulada

Se reprodujeron en loopback los títulos, URL y fragmentos de 13 listas no vacías de las 16 consultas propias de este informe y del [anterior](budget-replay.md). Se excluyeron los enlaces internos. Se usó el orden de las capturas, ya procesado por el buscador. El índice simulado devolvía la misma lista a cualquier consulta alternativa. Los números identifican candidatos de cada captura. La evaluación manual usa título, URL y fragmento. No presupone permiso, contenido ni éxito de descarga.

| Lugar | Antes | Después | Evaluación |
|---|---|---|---|
| Brooklyn Museum | 1,2 | 1,2 | Reseña y programa sobre arte |
| Museo del Prado | 2,3 | 2,3 | Ficha y biografía ajena. La enciclopedia quedó excluida por ambigüedad |
| Anfield | 1,2 | 3,4 | Dos páginas del estadio en lugar de una y un hotel |
| Philadelphia Museum of Art | 1,2 | 6,2 | Perfil en lugar de noticia del cambio de nombre |
| Museo Reina Sofía | 1,3 | 1,5 | Sigue la venta de entradas, el museo sustituye a la fundación |
| London Zoo | 1,2 | 1,2 | Portada y enciclopedia |
| Royal Botanic Garden | 1,2 | 1,2 | Primera portada sin corroboración local, segunda explícita |
| Tower Bridge | 1,2 | 5,2 | Fotos centradas en el puente en lugar de noticia incidental. Valor editorial incierto |
| Fenway Park | 1,2 | 1,2 | Reseña e historia deportiva |
| National Gallery of Ireland | — | — | Sin coincidencia suficiente tras dos búsquedas |
| Museo de Bellas Artes | 8 | 8 | Solo archivo de noticias local, predominan homónimos |
| Science World | 2,4 | 1,3 | Presentación y reseña en lugar de portada y registro |
| Château de Chambord | 1,4 | 1,2 | Regresión en segunda posición. Un registro desplaza a la portada aparente |

Once listas mostraban una página potencialmente centrada en el lugar. En seis cambió la pareja elegida. Tres cambios de primer resultado sustituyeron una noticia o portada genérica por perfil, fotos o presentación. Anfield cambió entre dos páginas pertinentes. Un resultado registral puede parecer un perfil por su título exacto. No se asignó una ganancia de datos a esas sustituciones.

## Pruebas de contenido con respuestas controladas

Los dos binarios procesaron 17 consultas sin URL ni facetas con HTTPS de índice e HTTP de editor simulados. Cada uno hizo 18 GET efectivos de contenido y obtuvo 18 textos. Las peticiones al índice pasaron de 17 a 18. El caso con expansión pasó de 86 a 1556 ms, máximo nuevo. Se recibieron 22 y 28 pasajes respectivamente, cero citas y cero fichas.

- En cuatro frases sobre fundación, construcción y apertura se recuperaron cuatro fechas antes omitidas. En tres controles de asientos, habitaciones y días los falsos pasajes históricos bajaron de tres a cero.
- Dos definiciones en inglés y español pasaron de omitidas a seleccionadas. La negación, el objeto distinto, la otra entidad y el anexo siguieron sin producir datos atribuidos. Se comprobó la deduplicación con espacios no separables.
- En dos consultas distintas, una por ordenación y otra por búsqueda alternativa, la lectura pasó del festival al perfil y recuperó el año esperado. El enlace interno pasó de una noticia a la sección histórica. Esta última repite el año de la portada y no se cuenta como dato adicional.

Reproducción desde la raíz con Linux y el ejecutable compilado con `web-engines,scrape`. Para la referencia usar este mismo guion con `beforetopic` y la ruta al binario anterior.

```sh
PIRGANO_FIXTURE_TOPIC=1 PIRGANO_FIXTURE_BUILD=aftertopic \
PIRGANO_FIXTURE_BIN=target/debug/pirgano \
unshare --user --map-current-user --net --mount --propagation private --keep-caps \
  sh -ec 'ip link set lo up && python3 examples/places-documents/locality-replay.py'
```

## Consultas HTTP públicas independientes

Ocho nombres y localidades distintos, sin URL ni facetas, con Mwmbl y dos lecturas como máximo, sin Chromium. Se respetaron las exclusiones previas. Los tiempos internos de consulta se repiten por URL, junto con los resultados brutos del índice. Máximo externo de 2900 ms.

Ambas tandas produjeron dos textos y ninguna cita o ficha. En la primera se recuperaron una descripción del puente y una reseña del estadio. En la segunda los dos textos trataban del mismo centro científico. Hubo una definición útil repetida con espacios distintos. La respuesta en vivo procede del binario previo a la corrección final de duplicados. Se reconstruyó localmente el párrafo a partir del texto recuperado, sin conservar el DOM original ni repetir la consulta. La referencia y el binario final devolvieron una copia cada uno y el intermedio dos. Las consultas distintas no demuestran una ganancia en vivo.

Persisten limitaciones con títulos ambiguos, idiomas, adverbios irregulares, fechas con contexto posterior y sujetos implícitos. Los índices rápidos tampoco garantizan permiso de lectura ni texto utilizable.

### 46bd4df

| Lugar y tiempo (ms) | Índice | URL seleccionada o comprobada | Robots | GET | HTTP | Caracteres | Pasajes sin verificar | Citas | Decisión |
|---|---:|---|---|---:|---|---:|---:|---:|---|
| Royal Botanic Garden · 768 | 15 | `http://royalbotanicgarden.org/` | 301 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |
| Royal Botanic Garden · 768 | 15 | `https://rbge.org.uk/` | 302 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |
| Museo Guggenheim · 1503 | 0 | — | — | 0 | — | 0 | 0 | 0 | deadline |
| Tower Bridge · 1585 | 15 | `https://www.ianvisits.co.uk/articles/tower-bridge-salutes-slavery-ship-64/` | 200 invalid_policy | 0 | — | 0 | 0 | 0 | robots_unavailable |
| Tower Bridge · 1585 | 15 | `https://wellcomecollection.org/concepts/y8q4qprr` | 200 parsed | 1 | 200 | 736 | 1 | 0 | locality_unconfirmed |
| Fenway Park · 2451 | 15 | `https://www.cntraveler.com/activities/boston/fenway-park` | 200 parsed | 1 | 200 | 3350 | 1 | 0 | locality_unconfirmed |
| Fenway Park · 2451 | 15 | `http://sabr.org/bioproj/park/375803` | 301 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |

Totales de la ronda. 4 consultas, 45 resultados, 6 selecciones, 2 GET, 2 respuestas, 2 textos, 2 pasajes, 0 citas, 0 campos, 55 enlaces, 0 internos.

### Versión anterior a deduplicar espacios

| Lugar y tiempo (ms) | Índice | URL seleccionada o comprobada | Robots | GET | HTTP | Caracteres | Pasajes sin verificar | Citas | Decisión |
|---|---:|---|---|---:|---|---:|---:|---:|---|
| National Gallery of Ireland · 1765 | 30 | — | — | 0 | — | 0 | 0 | 0 | no_eligible_publisher |
| Museo de Bellas Artes · 676 | 15 | `https://cincodias.elpais.com/noticias/museo-bellas-artes-sevilla/` | 200 invalid_policy | 0 | — | 0 | 0 | 0 | robots_unavailable |
| Science World · 1981 | 15 | `https://www.scienceworld.ca/about/` | 200 parsed | 1 | 200 | 4401 | 2 | 0 | locality_unconfirmed |
| Science World · 1981 | 15 | `https://www.cntraveler.com/activities/vancouver/science-world` | 200 parsed | 1 | 200 | 4277 | 1 | 0 | locality_unconfirmed |
| Château de Chambord · 2802 | 15 | `http://en.wikipedia.org/wiki/Chambord_castle` | 301 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |
| Château de Chambord · 2802 | 15 | `https://www.wikidata.org/wiki/Q205367` | 200 parsed | 1 | 200 | 0 | 0 | 0 | timeout |

Totales de la ronda. 4 consultas, 75 resultados, 5 selecciones, 3 GET, 3 respuestas, 2 textos, 3 pasajes, 0 citas, 0 campos, 64 enlaces, 0 internos.
