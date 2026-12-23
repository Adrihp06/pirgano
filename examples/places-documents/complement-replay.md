# Segunda fuente y recuperación de pasajes

Comparación con `931c5a7`. El selector anterior podía dedicar las dos lecturas a perfiles redundantes. Si robots impedía una lectura, solo podía aprovechar la plaza mediante un enlace interno útil. La versión nueva mantiene la primera selección y compara el valor adicional de perfiles de otros editores. Da prioridad a candidatos centrados en la entidad, con localidad y señales de otra faceta o fecha. Mantiene el orden original como desempate.

En lectura pública con dos plazas, si una comprobación de robots termina sin enviar una petición de contenido y no se ha reutilizado esa plaza para un enlace interno, se puede comprobar un editor independiente más. La comprobación anterior queda en `policy_observation`. No se repite el acceso rechazado. Tras dos lecturas, incluso si una era irrelevante, no se hace una tercera. Un rechazo HTTP del cuerpo también consume su plaza. Los editores alternativos siguen sujetos a política, robots, red y tiempo restante. La comparación de marcas de dominio y de fragmentos largos idénticos es heurística.

## Entradas controladas idénticas

Se ejecutaron dos binarios reales en redes aisladas con un índice HTTPS y editores HTTP simulados, sin URL inicial ni facetas. Los 17 controles hicieron las mismas consultas en ambas versiones. Se comprobó la URL y el texto literal de cada fecha esperada. Una fecha sugerida por el índice no cuenta como dato extraído.

| Medida | Referencia | Cambio |
|---|---:|---:|
| Comprobaciones de robots | 25 | 28 |
| GET de contenido | 18 | 21 |
| Textos | 17 | 20 |
| Pasajes sin verificar de cualquier clase | 17 | 27 |
| Casos con fecha correcta en pasaje con URL | 0 | 7 |
| Falsos pasajes históricos en cinco controles negativos | 0 | 0 |
| Citas verificadas y fichas | 0 | 0 |
| Máximo del proceso en ms | 93 | 106 |

- Una pareja de perfiles genéricos dejó paso a un perfil y una referencia con la fecha. La referencia pasó del tercer puesto a la segunda lectura.
- Tres casos recuperaron una fecha al consultar otro editor tras prohibición, formato de robots incompatible o dos prohibiciones. Ante dos prohibiciones solo se buscó una alternativa. No hubo más de dos GET por consulta.
- En tres controles el texto ya contenía el dato. El extractor exigía que el año siguiera inmediatamente a una preposición. Ahora reconoce además día, mes y año en inglés y español y valida el calendario. Rechazó dos fechas imposibles, una cantidad de asientos, otro sujeto y la inauguración de una exposición.
- Los otros cinco controles cubren rechazo HTTP del contenido, exclusión configurada, otra ruta en el mismo host, duplicado del fragmento y límite explícito de una lectura.

Los siete casos positivos contienen fechas repetidas en distintos escenarios. El recuento mide recuperación por consulta. Ninguna de las fechas valida por sí sola el municipio.

Reproducción desde la raíz en Linux con la CLI de depuración y las características `web-engines,scrape`. Para la referencia, usar este mismo guion con `beforepair` y la ruta al binario anterior.

```sh
PIRGANO_FIXTURE_PAIR=1 PIRGANO_FIXTURE_BUILD=afterpair \
PIRGANO_FIXTURE_BIN=target/debug/pirgano \
unshare --user --map-current-user --net --mount --propagation private --keep-caps \
  sh -ec 'ip link set lo up && python3 examples/places-documents/locality-replay.py'
```

## Listas reconstruidas

Con los títulos, URL y fragmentos ya ordenados de 19 listas propias no vacías de las rondas de presupuesto, selección temática y esta ronda, se repitió la selección en loopback. Se excluyeron los enlaces internos. Las respuestas de editores reales no se reprodujeron. El índice devolvió la misma lista en búsquedas alternativas. En 15 listas no cambió la pareja final y en cuatro cambió la segunda posición. Los números identifican candidatos de las capturas.

| Consulta | Antes | Después | Interpretación |
|---|---|---|---|
| Museo Reina Sofía | 1,5 | 1,8 | La segunda deja el dominio de la primera por otro perfil local. Puede perderse contenido institucional |
| Tower Bridge | 5,2 | 5,3 | El nuevo fragmento anuncia la fecha de apertura. Falta comprobar el cuerpo |
| Museu Picasso | 2,4 | 2,5 | Un perfil descriptivo desplaza a un registro |
| Château de Chambord | 1,2 | 1,3 | Sustitución tras fallo de robots simulado. No indica un rechazo real |

No se contabilizó como mejora de datos ninguna de estas sustituciones.

## HTTP en vivo

Ocho consultas independientes con Mwmbl, sin registros adicionales ni Chromium. Los tiempos internos y resultados brutos del índice se repiten por URL. Máximo externo de 2917 ms. Ambas rondas tuvieron un plazo de índice agotado. Las consultas distintas no demuestran una ganancia causal.

En la referencia, una descripción del museo de Los Ángeles llegaba al pasaje. En la nueva ronda dos lugares dieron tres textos. La portada del teatro contenía información sobre un recorrido y el enlace interno respondió, pero agotó el plazo antes de extraer texto. Una página del museo londinense conservó en el cuerpo una fila de fundación con año y antigüedad. El pasaje de localidad se quedó en las coordenadas. El extractor de tablas exige título propio coincidente y año simple. El Markdown conservado no permite confirmar el DOM original. El otro pasaje trataba de un proyecto de jardines. No se verificaron citas ni fichas. Ninguna consulta viva activó la nueva sustitución de editor. En el caso con robots inválido la otra lectura consumió el tiempo disponible.

Persisten pérdidas con tablas sin atribución clara, sujetos implícitos y fechas con información posterior. La desambiguación y las comprobaciones de localidad no se relajaron.

### 931c5a7

| Lugar y tiempo (ms) | Índice | URL seleccionada o comprobada | Robots | GET | HTTP | Caracteres | Pasajes sin verificar | Citas | Decisión |
|---|---:|---|---|---:|---|---:|---:|---:|---|
| The Broad · 1173 | 15 | `https://www.cntraveler.com/activities/los-angeles/the-broad-museum` | 200 parsed | 1 | 302 | 0 | 0 | 0 | redirect_policy |
| The Broad · 1173 | 15 | `https://dsrny.com/project/the-broad` | 200 parsed | 1 | 200 | 4277 | 1 | 0 | locality_unconfirmed |
| Bristol Cathedral · 750 | 15 | `http://bristol-cathedral.co.uk/` | 301 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |
| Bristol Cathedral · 750 | 15 | `https://www.youtube.com/@BristolCathedralVideo` | 200 parsed | 1 | 302 | 0 | 0 | 0 | redirect_policy |
| Museu Picasso · 2802 | 15 | `https://museupicassobcn.cat/` | 200 invalid_policy | 0 | — | 0 | 0 | 0 | robots_unavailable |
| Museu Picasso · 2802 | 15 | `http://dbpedia.org/resource/Museu_Picasso` |  timeout | 0 | — | 0 | 0 | 0 | timeout |
| Denver Botanic Gardens · 1502 | 0 | — | — | 0 | — | 0 | 0 | 0 | deadline |

Totales de la ronda. 4 consultas, 45 resultados, 6 selecciones, 3 GET, 3 respuestas, 1 textos, 1 pasajes, 0 citas, 0 campos, 32 enlaces, 0 internos.

### Versión publicada

| Lugar y tiempo (ms) | Índice | URL seleccionada o comprobada | Robots | GET | HTTP | Caracteres | Pasajes sin verificar | Citas | Decisión |
|---|---:|---|---|---:|---|---:|---:|---:|---|
| Royal Ontario Museum · 1501 | 0 | — | — | 0 | — | 0 | 0 | 0 | search_incomplete |
| Teatro Colón · 2801 | 15 | `https://teatrocolon.org.ar/` | 200 parsed | 1 | 200 | 2813 | 0 | 0 | locality_unconfirmed |
| Teatro Colón · 2801 | 15 | `https://teatrocolon.org.ar/colon-fabrica/` (interna) |  cached | 1 | 200 | 0 | 0 | 0 | timeout |
| Natural History Museum · 2527 | 15 | `https://en.wikipedia.org/wiki/Natural_History_Museum,_London` | 200 parsed | 1 | 200 | 4226 | 1 | 0 | locality_unconfirmed |
| Natural History Museum · 2527 | 15 | `https://www.bbc.co.uk/newsround/63101851` | 200 parsed | 1 | 200 | 2745 | 1 | 0 | locality_unconfirmed |
| Wrigley Field · 2803 | 15 | `https://www.cntraveler.com/activities/chicago/wrigley-field` | 200 parsed | 1 | 200 | 0 | 0 | 0 | timeout |
| Wrigley Field · 2803 | 15 | `https://alchetron.com/Wrigley-Field` | 200 invalid_policy | 0 | — | 0 | 0 | 0 | robots_unavailable |

Totales de la ronda. 4 consultas, 45 resultados, 6 selecciones, 5 GET, 5 respuestas, 3 textos, 2 pasajes, 0 citas, 0 campos, 96 enlaces, 1 internos.
