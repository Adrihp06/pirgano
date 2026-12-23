# Presupuesto y pasajes de Places

En `7d88f94`, el proveedor y el temporizador exterior limitaban el primer índice a un tercio de 2800 ms. Un resultado a los 1050 ms quedaba fuera aun con tiempo suficiente para leer. Esto reproduce un mecanismo de pérdida. Se desconocen las latencias que habrían tenido los cinco índices vencidos de la evaluación independiente. Tampoco se conoce la estructura del pasaje omitido allí.

En lectura pública, el primer índice dispone ahora de hasta 1500 ms para solicitudes de 3 s. Una respuesta rápida deja el resto disponible de inmediato. Se reservan 1300 ms para las etapas posteriores y 200 ms externos para el proceso. Por debajo de 1950 ms de presupuesto interno se mantiene el reparto por tercios. Los topes son cooperativos. Los catálogos y la búsqueda alternativa conservan sus propios límites. Un índice vencido termina la búsqueda sin reintento.

Sin facetas, el selector anterior buscaba la localidad. Una referencia a visitantes podía desplazar la historia del lugar. Tras verificar, se permite conservar aparte un pasaje histórico con sujeto explícito o una fila simple de tabla con título propio coincidente. Se conserva la URL y, en tablas, el título y la pareja de celdas. La señal léxica de nombre y municipio se registra por separado en título y cuerpo. Ninguna de estas señales autoriza una cita.

## Mismo tráfico simulado para ambos binarios

CLI real de depuración con `web-engines,scrape`, HTTPS de índice e HTTP de editor en loopback aislado, sin red exterior. Cada control hizo una sola petición al índice. Tiempos del proceso en ms incluyendo arranque.

| Índice y cuerpo simulados en ms | 7d88f94 | Cambio | Resultado con el cambio |
|---|---:|---:|---|
| 50 + 100 | 238 | 237 | Texto y pasaje histórico |
| 1050 + 100 | 954 | 1238 | De índice vencido a texto y pasaje |
| 1250 + 950 | 953 | 2287 | De índice vencido a texto y pasaje |
| 1700 + 0 | 952 | 1521 | Ambos índices vencidos, cero lecturas |
| 1200 + 1900 | 952 | 2821 | Vence la lectura en lugar del índice |
| 50 + 1800 | 1936 | 1934 | Se conserva la lectura larga |

En 16 controles, los plazos agotados del índice bajaron de cuatro a uno. Las selecciones y GET pasaron de 12 a 15, los textos de 12 a 14 y los pasajes sin verificar de 11 a 20. Se recuperaron siete pasajes históricos donde antes había cero, seis en prosa y uno en tabla. Dos dependieron del margen adicional y cinco de la selección del pasaje. Una cita de ubicación con país se conservó en ambos. No se generaron fichas. Ninguna de las seis variantes negativas añadió una pista histórica ni una cita (otra tabla, tabla sin título, otra entidad, negación, exposición y sede incompatible).

Para reproducir en Linux se usa este mismo guion con cada ejecutable. Para la referencia, cambiar `afterbudget` por `beforebudget` y apuntar al binario anterior.

```sh
PIRGANO_FIXTURE_BUDGET=1 PIRGANO_FIXTURE_BUILD=afterbudget \
PIRGANO_FIXTURE_BIN=target/debug/pirgano \
unshare --user --map-current-user --net --mount --propagation private --keep-caps \
  sh -ec 'ip link set lo up && python3 examples/places-documents/locality-replay.py'
```

## HTTP público en vivo

Ocho consultas distintas sin URL, sin facetas, con Mwmbl, sin registros ni Chromium, dos documentos como máximo y 3000 ms. Se excluyeron los hosts con rechazo previo. Las cifras de índice suman resultados antes de deduplicar y se repiten por consulta. Tiempos internos de la CLI. El máximo externo fue 2871 ms.

Las tandas independientes evitan repetir accesos. No permiten inferir mejora causal. Los cuatro índices nuevos tardaron de 264 a 467 ms, dentro del límite anterior. En la primera tanda, los textos de Brooklyn y el Prado trataban del lugar y el de Santa Rosa era ajeno. En la segunda, solo la página del estadio aportó historia del lugar, pero el pasaje seleccionado trataba del club. También se recuperaron un hotel y una noticia sobre el nombre del museo. Los tres cuerpos incluían coincidencias de nombre y ciudad. Ninguna lectura produjo una cita, una ficha o un nuevo pasaje histórico con el patrón estricto. Hubo cuatro redirecciones de robots y un tipo de medio incompatible en la segunda tanda. Se detuvo el acceso en cada caso.

El selector sigue perdiendo sujetos implícitos, tablas sin título propio, fechas complejas y otras lenguas. Una ubicación explícita seguida de una segunda oración en el mismo párrafo también quedó sin verificar en un ensayo aislado. Se mantuvo el criterio de verificación.

### 7d88f94

| Lugar y tiempo (ms) | Índice | URL seleccionada o comprobada | Robots | GET | HTTP | Caracteres | Pasajes sin verificar | Citas | Decisión |
|---|---:|---|---|---:|---|---:|---:|---:|---|
| Old Trafford · 935 | 0 | — | — | 0 | — | 0 | 0 | 0 | deadline |
| Brooklyn Museum · 1709 | 15 | `https://www.cntraveler.com/activities/brooklyn-museum` | 200 parsed | 1 | 200 | 3021 | 1 | 0 | locality_unconfirmed |
| Brooklyn Museum · 1709 | 15 | `https://www.npr.org/transcripts/5526190` | 403 access_denied | 0 | — | 0 | 0 | 0 | robots_unavailable |
| Museo del Prado · 2776 | 26 | `https://vici.org/vici/55613` | 200 parsed | 1 | 200 | 1216 | 1 | 0 | locality_unconfirmed |
| Museo del Prado · 2776 | 26 | `https://tl.wikipedia.org/wiki/Rosa_ng_Lima` | 200 parsed | 1 | 200 | 4523 | 0 | 0 | entity_unconfirmed |
| Edinburgh Zoo · 935 | 0 | — | — | 0 | — | 0 | 0 | 0 | deadline |

Totales de la ronda. 4 consultas, 41 resultados, 4 selecciones, 3 GET, 3 respuestas, 3 textos, 2 pasajes, 0 citas, 0 campos, 87 enlaces, 0 internos.

### Versión publicada

| Lugar y tiempo (ms) | Índice | URL seleccionada o comprobada | Robots | GET | HTTP | Caracteres | Pasajes sin verificar | Citas | Decisión |
|---|---:|---|---|---:|---|---:|---:|---:|---|
| Anfield · 1578 | 15 | `https://kids.kiddle.co/Anfield` | 200 parsed | 1 | 200 | 4503 | 1 | 0 | locality_unconfirmed |
| Anfield · 1578 | 15 | `https://the-glenbuck-anfield-liverpool.liverpool-hotels.org/en/` | 200 parsed | 1 | 200 | 4288 | 1 | 0 | locality_unconfirmed |
| Philadelphia Museum of Art · 838 | 15 | `https://hyperallergic.com/philadelphia-art-museum-says-goodbye-to-pham/` | 200 parsed | 1 | 200 | 487 | 1 | 0 | locality_unconfirmed |
| Philadelphia Museum of Art · 838 | 15 | `http://philamuseum.org/` | 308 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |
| Museo Reina Sofía · 625 | 15 | `https://entradas.museoreinasofia.es/` | 200 media_type | 0 | — | 0 | 0 | 0 | robots_unavailable |
| Museo Reina Sofía · 625 | 15 | `http://www.museoreinasofia.es/museo/fundacion` | 301 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |
| London Zoo · 590 | 15 | `http://www.londonzoo.org/` | 301 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |
| London Zoo · 590 | 15 | `http://en.wikipedia.org/wiki/London_zoo` | 301 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |

Totales de la ronda. 4 consultas, 60 resultados, 8 selecciones, 3 GET, 3 respuestas, 3 textos, 3 pasajes, 0 citas, 0 campos, 96 enlaces, 0 internos.
