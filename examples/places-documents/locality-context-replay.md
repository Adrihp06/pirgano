# PR #1: contexto de sede y país

Reproducción de los **36 escenarios** de la revisión independiente de
`d5e6d89` sobre tres binarios, más **17 controles nuevos** sobre la corrección.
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

El filtro es conservador. Una negación ajena a la sede o una preposición
con uso no geográfico pueden impedir la atribución de una cita válida.
Los ejemplos sintéticos no miden la frecuencia de esos errores.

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

Validación local adicional: **524 pruebas Rust pasaron, una ignorada**, en
`pirgano`, `pirgano-core`, `pirgano-eval`, `pirgano-fetch`,
`pirgano-providers` y `pirgano-retrieval`, incluidos los contratos de CLI,
MCP y REST. Los **54 controles legacy congelados** no cambiaron.
`cargo test --workspace --offline` no pudo iniciar: no estaba en caché
`html-escape v0.3.1`; no se descargó. El replay no demuestra cobertura ni
latencia de Internet, ni permite tomar los pasajes por fichas completas.
