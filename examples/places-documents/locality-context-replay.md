# PR #1: contexto de sede y país

Reproducción de los **36 escenarios** de la revisión independiente de
`d5e6d89` sobre tres binarios, más **67 controles nuevos** sobre la corrección.
El fixture reconstruye el DOM a partir del encabezado y párrafos públicos
conservados para Leighton Library, y del contacto de La Neomudéjar. Wanlockhead
es sintético; no reproduce el cuerpo de la visita histórica.

- Leighton Library / Dunblane recupera las tres citas con el encabezado
  identificable y párrafos de la misma sección. Sin `query` no se atribuyen al
  lugar: quedan tres candidatos. El horario fechado no prueba apertura actual.
- «Madrid, España» no contradice «Madrid» ni «Madrid, Spain». «Madrid, Colombia»
  no confirma Madrid, España; si la misma sede afirma ambos países, no se emite
  cita ni siquiera para la petición sin país. El contacto visible y Photon
  también prueban calificadores compatibles e incompatibles. En Photon, un país
  ausente no basta para una petición calificada.
- El lector de Madrid de la página sobre Quito, una sede anexa o un párrafo
  de otra sección no reciben el ancla. El distrito Amsterdam no suplanta a
  Rotterdam: el objeto se conserva como candidato sin coordenadas ni dirección.
- Wanlockhead sigue siendo candidato: el extractor devuelve encabezado y
  párrafo concatenados, no un pasaje atribuible del DOM. El control de oración
  muy corta sigue por debajo del umbral mínimo del extractor.

## Herencia de localidad

El replay del repositorio incluye seis controles de ámbito. Con el mismo
encabezado de Dunblane, se acepta el horario de la biblioteca y se retienen
como candidatos la negación de sede, el horario en Glasgow, la ubicación
entre comas y dos variantes de traslado. Una frase posterior no recupera
por sí sola la localidad del encabezado descartado.

En una ejecución independiente de 73 solicitudes por binario frente a
`ad6db1c`, solo cambiaron los casos 63, 70, 71 y 73 al comparar resultados,
citas, extractos sin verificar y registros de lugares. Las cinco citas de
esos casos pasaron a extractos sin verificar (`locality_unconfirmed`).
Los seis controles incluidos aquí se solapan con esa evaluación.

## Comparación de 101 solicitudes frente a `18f6344`

Se repitieron los 73 casos anteriores y 14 pares de controles en inglés y
español con el binario real. Las tres rondas de la corrección coincidieron.
Los primeros 73 mantuvieron resultados, citas, extractos sin verificar y
registros de lugares. Los pares están en `fixtures/locality-pairs.json`.
El replay incluido ejecuta 103 solicitudes y su numeración difiere de la
evaluación independiente de 101.

| Casos de la evaluación independiente | Cambio en citas por caso | Contexto |
|---|---|---|
| 74, 76, 88, 100 | 0 → 1 | No se cobra entrada o no se exige reserva |
| 78, 90 | 0 → 1 | Idioma de las visitas |
| 80, 92 | 0 → 1 | Temporada de apertura |
| 84, 96 | 0 → 1 | Traslado interno de la colección |
| 83, 95 | 1 → 0 | Dirección numerada de otra ciudad |
| 85, 97 | 1 → 0 | Cambio de sede a otra ciudad |
| 82, 86, 94, 98 | 1 → 1 | Horario o actividad local |
| 75, 77, 79, 81, 87, 89, 91, 93, 99, 101 | 0 → 0 | Negación o ubicación incompatible |

En esa versión las direcciones numeradas exigían una coma antes del municipio.
El filtro usa vocabulario limitado para identificar idiomas, horarios,
negaciones y traslados. Puede perder citas o atribuirlas mal ante expresiones
no previstas. Los pares sintéticos no estiman la frecuencia de esos errores.

## Comparación histórica de 121 solicitudes de `7fe5e87` frente a `87bc70f`

Con los dos binarios locales y la red limitada a loopback se conservaron los
101 resultados anteriores, incluidas las citas, las abstenciones, los
extractos sin verificar y los registros de lugares. En los diez pares
adicionales se conservaron ocho positivos y las citas falsas bajaron de
cinco a cero.

| Casos independientes | Citas por caso | Motivo |
|---|---|---|
| 113, 115, 117 | 1 → 0 | El objeto identifica una sede y el destino es otra ciudad |
| 119, 121 | 1 → 0 | La frase completa describe una dirección, aunque empiece por una estación |
| 102–105 | 0 → 0 | Sin coma que delimite la ciudad, se pierden también los positivos 102 y 104 |
| 106, 108, 110, 112, 114, 116, 118, 120 | 1 → 1 | Dirección compatible, movimiento interno o temporada |
| 107, 109, 111 | 0 → 0 | Dirección o traslado incompatibles |

En Leighton, el texto de un aviso o una línea de metadatos puede quedar
entre el encabezado y la cita. Cada párrafo que hereda la localidad debe
identificar a la entidad. Una sede competidora o una negación de ubicación
interrumpe la atribución para los párrafos siguientes del bloque.

| Reconstrucción del texto capturado | Citas antes → después |
|---|---|
| Mínima | 3 → 3 |
| Con patrono | 0 → 3 |
| Con aviso de visitas | 1 → 3 |
| Con ambos | 0 → 3 |
| Todos los bloques de texto capturados | 0 → 3 |

Se verificó la igualdad de faceta, texto y encabezado con las tres citas
de la versión mínima. Se reconstruyó HTML a partir del texto extraído, sin
reproducir el DOM original ni consultar otra vez al publicador. El replay
del repositorio incluye la variante con ambos avisos y seis pares nuevos.
La clasificación de sujetos y destinos sigue siendo heurística. Un aviso
ambiguo puede ocultar un cambio de sede y una referencia incidental a otra
localidad puede impedir una cita válida.

## Diagnóstico de Leighton y comparación frente a `7fe5e87`

Las tres respuestas HTTP 200 archivadas de Leighton contienen el mismo
Markdown truncado (3545 caracteres, prefijo SHA-256 `36902686378d`).
También coinciden las tres facetas, sus extractos y encabezados. En
`12ca679` bastaba que el pasaje o el encabezado plano mencionase la localidad.
En `87bc70f` y `7fe5e87` se requieren una afirmación de sede o una relación
estructural verificable y los tres extractos quedan sin verificar.

Ninguna de las respuestas conserva el HTML ni los bloques locales, que se
excluyen de la serialización. El intento de guardar la página agotó los
tres segundos antes de obtener respuesta de robots y no se pidió la portada.
No se puede determinar si en vivo faltaba el bloque, la coincidencia del
pasaje o el sujeto. **No se ha verificado una recuperación en el sitio real.**

En loopback se compararon 13 variantes sintéticas de Leighton. Seis
reconstrucciones conservaron las tres citas. La séptima pasó de cero a tres
cuando el encabezado y el cuerpo estaban en dos contenedores anónimos
contiguos que formaban todo el contenido de un artículo. También se admite
esta estructura dentro de una sección. Se descartan envoltorios con
atributos, tarjetas adicionales, texto intermedio y secciones anidadas.
La estructura real de la página sigue sin conocerse.

De los seis avisos intermedios, el patrono neutro conservó una cita y la
ubicación explícita incompatible siguió sin cita. Los otros cuatro dejaron
de atribuir a Dunblane el horario posterior a un cambio de servicios,
dirección o edificio. Se añadieron variantes en español y controles de
destinos compatibles. El vocabulario de servicios y destinos es limitado.

En las 121 solicitudes independientes solo cambiaron los positivos 102 y
104, de cero a una cita cada uno. Se mantuvieron sin cita 103 y 105 y los
otros negativos de los 24 pares. Sin coma solo se reconoce la forma
numerada con un nombre de vía de una palabra y un tipo de vía conocido.
Se compara todo el municipio restante. No se geocodifica ni se comprueba
que la calle exista. Otras direcciones ambiguas pueden quedar sin verificar.

## Reproducción sin proveedores

Desde la raíz, con Linux, espacios de nombres de usuario habilitados, `ip`,
`mount`, `setpriv`, OpenSSL y Python 3:

```sh
cargo build --offline --locked --no-default-features --features web-engines,scrape -p pirgano
unshare --user --map-current-user --net --mount --propagation private --keep-caps \
  sh -ec 'ip link set lo up; exec python3 examples/places-documents/locality-replay.py'
```

El programa se niega a ejecutar si detecta interfaces distintas de loopback o
rutas externas; mapea los hosts únicamente dentro del espacio aislado y usa
una CA efímera. No instala nada ni toca el binario compartido. Para las
comparaciones, repetir con `PIRGANO_FIXTURE_BUILD=b3` y luego `d5`,
y `PIRGANO_FIXTURE_BIN` apuntando a los binarios locales de `b3b2add` y
`d5e6d89` respectivamente (mismas features). Cada ejecución imprime dónde
escribió `rows.json` con las solicitudes, respuestas y tráfico del fixture.

## Comparación de los 36 escenarios originales

En páginas, **citas/candidatos de pasaje**; estos últimos sólo existen como
campo separado en la corrección. La columna de `b3b2add` cuenta lo que ese
binario *reportó* como cita, incluso en los falsos positivos. Los candidatos
OSM no son pasajes y no satisfacen facetas. «—» significa sin cita ni registro,
no necesariamente un error: las aserciones verifican acceso, redirecciones,
opt-in, diagnósticos y ausencia de lecturas no autorizadas por separado.

| # | Escenario | b3b2add | d5e6d89 | Corrección |
|---:|---|---|---|---|
| 1 | recorded-zero — Museum of Lead Mining | 15 previews | 15 previews | 15 previews |
| 2 | recorded-zero — Leighton Library | 9 previews | 9 previews | 9 previews |
| 3 | recorded-zero — Castillo de Zafra | 1 previews | 1 previews | 1 previews |
| 4 | recorded-zero — La Neomudéjar | 2 previews | 2 previews | 2 previews |
| 5 | recorded-zero — Kilmartin Museum | 8 previews | 8 previews | 8 previews |
| 6 | contact-together | 1/0 | 1/0 | 1/0 |
| 7 | contact-split | 0/0 (`locality_unconfirmed`) | 0/0 (`locality_unconfirmed`) | 0/0 (`locality_unconfirmed`) |
| 8 | locality-false-positive | 1/0 | 0/0 (`locality_unconfirmed`) | 0/1 (`locality_unconfirmed`) |
| 9 | robots-deny | 0/0 (`robots_denied`) | 0/0 (`robots_denied`) | 0/0 (`robots_denied`) |
| 10 | robots-unavailable | 0/0 (`robots_unavailable`) | 0/0 (`robots_unavailable`) | 0/0 (`robots_unavailable`) |
| 11 | site-403 | 0/0 (`access_denied`) | 0/0 (`access_denied`) | 0/0 (`access_denied`) |
| 12 | site-429 | 0/0 (`rate_limited`) | 0/0 (`rate_limited`) | 0/0 (`rate_limited`) |
| 13 | locality-false-positive-no-facets | 1/0 | 0/0 (`locality_unconfirmed`) | 0/1 (`locality_unconfirmed`) |
| 14 | historical-leighton | 3/0 | 0/0 (`locality_unconfirmed`) | 3/0 |
| 15 | historical-leighton — sin entidad | 2/0 | 0/0 (`locality_unconfirmed`) | 0/3 (`locality_unconfirmed`) |
| 16 | historical-wanlockhead | 1/0 | 0/0 (`locality_unconfirmed`) | 0/1 (`locality_unconfirmed`) |
| 17 | explicit-location | 0/0 (`locality_unconfirmed`) | 0/0 (`locality_unconfirmed`) | 0/0 (`locality_unconfirmed`) |
| 18 | explicit-location-long | 1/0 | 1/0 | 1/0 |
| 19 | explicit-qualified | 1/0 | 0/0 (`locality_conflict`) | 1/0 |
| 20 | explicit-conflict | 1/0 | 0/0 (`locality_conflict`) | 0/1 (`locality_conflict`) |
| 21 | explicit-leighton | 2/0 | 1/0 | 2/0 |
| 22 | catalog-suppression — sin búsqueda | — | — | — |
| 23 | catalog-suppression — vista previa | — | — | — |
| 24 | van-gogh-redirect | 0/0 (`redirect_policy`) | 0/0 (`redirect_policy`) | 0/0 (`redirect_policy`) |
| 25 | osm-exact | 1 OSM | 1 OSM | 1 OSM |
| 26 | osm-ambiguous | — | 2 leads (`ambiguous_match`) | 2 leads (`ambiguous_match`) |
| 27 | osm-wrong-city | — | 1 leads (`city_conflict`) | 1 leads (`city_conflict`) |
| 28 | osm-district-collision | 1 OSM | 1 leads (`city_conflict`) | 1 leads (`city_conflict`) |
| 29 | osm-duplicate | 1 OSM | 1 OSM | 1 OSM |
| 30 | photon-403 | — | — | — |
| 31 | photon-429 | — | — | — |
| 32 | photon-redirect | — | — | — |
| 33 | mwmbl-invalid | — | — | — |
| 34 | mwmbl-late | — | — | — |
| 35 | wikidata-explicit-block | — | — | — |
| 36 | wikidata-unknown | — | — | — |

Validación local adicional: **527 pruebas Rust pasaron, una ignorada**, en
`pirgano`, `pirgano-core`, `pirgano-eval`, `pirgano-fetch`,
`pirgano-providers` y `pirgano-retrieval`, incluidos los contratos de CLI,
MCP y REST. Los **54 controles legacy congelados** no cambiaron.
`cargo test --workspace --offline` no pudo iniciar: no estaba en caché
`html-escape v0.3.1`; no se descargó. El replay no demuestra cobertura ni
latencia de Internet, ni permite tomar los pasajes por fichas completas.
