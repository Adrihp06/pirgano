# Places desde nombre y localidad

La selección local de `documents/v1` descartaba los resultados del buscador
sin autorización de lectura antes del primer GET al publicador. La ausencia
de permiso local no demuestra una negativa del sitio. El operador puede usar
[public.toml](public.toml) en una instancia autorizada para consultar páginas
públicas. El contrato de petición no incorpora un parámetro que amplíe permisos.
Los límites explícitos y el registro local tienen prioridad. Véanse
[alcance y ejemplo de CLI](../../docs/PUBLIC_DOCUMENTS.md#start-places-with-a-name-and-locality).

## Comparación reproducible sin red exterior

Con el binario de e6ea8ce y el nuevo, ejecutar desde la raíz en Linux,
cambiando la ruta y usando `before` para el anterior y `current` para el nuevo.

```sh
PIRGANO_FIXTURE_PUBLIC=1 PIRGANO_FIXTURE_BUILD=current PIRGANO_FIXTURE_BIN=target/debug/pirgano \
  unshare --user --map-current-user --net --mount --propagation private --keep-caps \
  sh -ec 'ip link set lo up && python3 examples/places-documents/locality-replay.py'
```

CLI y cliente HTTP reales con índice HTTPS y servidores de contenido simulados.
El anterior se ejecutó con su configuración predeterminada de permisos.
Solo leyó el control con permiso explícito (`narrow`, dos citas). El nuevo
activó la autorización general en el archivo de configuración. Las rutas
y motivos se comprueban contra el registro de los servidores.

| Control | GET de contenido con el modo público | Resultado | Citas |
|---|---|---|---|
| parallel | publisher.test/catalogue y archive.test/guide | 5 entradas, 4 URL únicas, dos 200 concurrentes comprobados mediante barrera, texto duplicado eliminado | 2 |
| homonym | archive.test/guide | 200, localidad explícita por encima del homónimo con nombre al inicio | 2 |
| follow | publisher.test/ y publisher.test/collections | dos 200, se omiten enlaces externos y con parámetros | 2 |
| limit | publisher.test/ | 200, sin segunda plaza | 1 |
| narrow | archive.test/guide | 200, se respeta la lista del cliente | 2 |
| blocked | ninguno | robots deniega | 0 |
| redirect | publisher.test/ | 302, se rechaza el salto de origen | 0 |
| challenge | publisher.test/ | 200, desafío de acceso | 0 |
| query | ninguno | URL con parámetros | 0 |
| mismatch | ninguno | entidad distinta | 0 |
| preview | ninguno | cero plazas | 0 |

Ejemplo sintético de atribución de la segunda página en `follow`.
La faceta `details` cita «The library holds medieval manuscripts and rare books donated by local families.»
en `http://publisher.test/collections`, bajo el encabezado «Orchid Library in Kenton».
El índice y el enlace sirvieron para descubrir la página. El pasaje salió del cuerpo.

## Mediciones con Internet

Consultas independientes con el archivo de ejemplo, dos plazas, 3000 ms por
consulta y separación entre consultas. Se usó HTTP estático sin Chromium.
Los tiempos incluyen el arranque de la CLI. Las rondas usan lugares distintos,
sin repetir peticiones para comparar cambios. No permiten estimar una mejora
causal. Se muestran las URL devueltas por el flujo tras deduplicar, sin
parámetros ni fragmentos. Las filas sin GET no recibieron una respuesta de
contenido. `unavailable` indica que no se pudo comprobar robots y el cliente
se abstuvo. No determina si el problema estaba en el sitio o en la red.
No se reintentaron bloqueos mediante otro cliente.

El primer 200 de la primera ronda fue un desafío, clasificado inicialmente
como entidad sin confirmar. Se añadió detección y se verificó con el control
local. En la segunda ronda el nombre al principio del título favoreció un
homónimo australiano en la consulta de York. La verificación impidió citarlo.
La versión publicada da prioridad a la localidad entre títulos que identifican
la entidad. El control de homónimos verifica el orden, sin repetir la consulta.
Una coincidencia geográfica en el índice sigue siendo solo una señal de orden.

**Resultado real.** En las tres rondas hubo 177 resultados del índice, 165
candidatos tras deduplicar y 27 selecciones. Robots quedó sin comprobar en
19. Los ocho GET de contenido devolvieron 200, incluido el desafío. Los 14
pasajes candidatos quedaron sin verificar y ninguna cita pasó el filtro.
En los seis casos de la versión publicada solo se descargaron las dos páginas
de Toronto. No se demostró seguimiento interno en Internet. El informe local
prueba el mecanismo y sus límites, sin acreditar cobertura editorial real.

Persisten errores de selección. Para Bristol se eligió una escuela y para
San Marino un alojamiento de otra ciudad. El filtro geográfico también
puede perder menciones válidas cuando una localidad figura dentro de una
descripción más larga que los predicados reconocidos. No se promovieron los
pasajes, los títulos ni los registros a citas para compensar estas pérdidas.

### Primera ronda, versión inicial

#### Royal Albert Hall · London · 898 ms

Términos para las facetas de identidad y detalle. concert, venue, hall / history, opened, built, capacity. El índice indicó 15 resultados.

| Orden | URL candidata | Selección o descarte | Robots | GET | HTTP | Motivo de abstención | Pasajes sin verificar | Citas |
|---|---|---|---|---|---|---|---|---|
| 1 | `https://acharts.co/album/14136` | seleccionada | allowed | 1 | 200 | entity_unconfirmed | 0 | 0 |
| 2 | `https://www.theguardian.com/uk/1999/sep/18/9` | seleccionada | unavailable | 0 | — | robots_unavailable | 0 | 0 |
| 3 | `https://www.theguardian.com/music/2007/jul/30/1` | read_limit | — | — | — | — | — | — |
| 4 | `https://www.theguardian.com/stage/2004/jun/11/dance` | read_limit | — | — | — | — | — | — |
| 5 | `https://www.theguardian.com/music/2004/apr/06/popandrock1` | read_limit | — | — | — | — | — | — |
| 6 | `https://www.theguardian.com/music/2008/may/26/popandrock` | read_limit | — | — | — | — | — | — |
| 7 | `https://www.ianvisits.co.uk/calendar/royal-albert-hall-2603/` | read_limit | — | — | — | — | — | — |
| 8 | `https://www.rollingstone.com/t/royal-albert-hall/` | read_limit | — | — | — | — | — | — |
| 9 | `https://metro.co.uk/tag/royal-albert-hall/` | read_limit | — | — | — | — | — | — |
| 10 | `https://www.ianvisits.co.uk/calendar/royal-albert-hall-tour-2-437591/` | read_limit | — | — | — | — | — | — |
| 11 | `https://www.spectator.co.uk/tag/royal-albert-hall/` | read_limit | — | — | — | — | — | — |
| 12 | `https://www.ianvisits.co.uk/venues/royal-albert-hall/` | read_limit | — | — | — | — | — | — |
| 13 | `http://en.wikipedia.org/wiki/Albert_Hall` | read_limit | — | — | — | — | — | — |
| 14 | `https://www.bbc.co.uk/news/uk-63610660` | read_limit | — | — | — | — | — | — |
| 15 | `https://www.bbc.com/news/uk-34753730` | read_limit | — | — | — | — | — | — |

#### Palacio de Bellas Artes · Ciudad de México · 1188 ms

Términos para las facetas de identidad y detalle. palacio, museo / historia, arquitectura, construcción. El índice indicó 4 resultados.

| Orden | URL candidata | Selección o descarte | Robots | GET | HTTP | Motivo de abstención | Pasajes sin verificar | Citas |
|---|---|---|---|---|---|---|---|---|
| 1 | `https://mymodernmet.com/es/palacio-bellas-artes/` | seleccionada | allowed | 1 | 200 | locality_unconfirmed | 2 | 0 |
| 2 | `https://en.wikipedia.org/wiki/en:Palacio_de_Bellas_Artes` | seleccionada | unavailable | 0 | — | robots_unavailable | 0 | 0 |
| 3 | `https://rud.vwh-wuppertal.de/news-of-seo/` | read_limit | — | — | — | — | — | — |
| 4 | `https://geekweek.interia.pl/tagi-kino,tId,92756` | read_limit | — | — | — | — | — | — |

#### Space Needle · Seattle · 1026 ms

Términos para las facetas de identidad y detalle. tower, landmark / built, opened, height, observation. El índice indicó 11 resultados.

| Orden | URL candidata | Selección o descarte | Robots | GET | HTTP | Motivo de abstención | Pasajes sin verificar | Citas |
|---|---|---|---|---|---|---|---|---|
| 1 | `https://www.worldatlas.com/landmarks/space-needle-seattle.html` | seleccionada | allowed | 1 | 200 | locality_unconfirmed | 3 | 0 |
| 2 | `https://www.atlasobscura.com/places/space-needle` | seleccionada | unavailable | 0 | — | robots_unavailable | 0 | 0 |
| 3 | `https://www.123rf.com/stock-photo/space_needle_seattle.html` | read_limit | — | — | — | — | — | — |
| 4 | `https://www.historylink.org/File/1424` | read_limit | — | — | — | — | — | — |
| 5 | `https://www.wired.com/2013/11/seattle/` | read_limit | — | — | — | — | — | — |
| 6 | `http://en.wikipedia.org/wiki/Space_needle` | read_limit | — | — | — | — | — | — |
| 7 | `http://www.archdaily.com/tag/space-needle/` | read_limit | — | — | — | — | — | — |
| 8 | `https://www.youtube.com/spaceneedle` | read_limit | — | — | — | — | — | — |
| 9 | `https://vimeo.com/347832541` | read_limit | — | — | — | — | — | — |
| 10 | `https://www.datagenetics.com/blog/july22015/` | read_limit | — | — | — | — | — | — |
| 11 | `http://www.youtube.com/watch` | source_policy | — | — | — | — | — | — |

#### Musée Rodin · Paris · 786 ms

Términos para las facetas de identidad y detalle. musée, sculpture / collection, histoire, visite. El índice indicó 15 resultados.

| Orden | URL candidata | Selección o descarte | Robots | GET | HTTP | Motivo de abstención | Pasajes sin verificar | Citas |
|---|---|---|---|---|---|---|---|---|
| 1 | `https://www.nz.kayak.com/Paris-Hotels_Musee-Rodin.L17858.36014.hotel.ksp` | seleccionada | unavailable | 0 | — | robots_unavailable | 0 | 0 |
| 2 | `https://www.il.kayak.com/Paris-Hotels_Musee-Rodin.L17858.36014.hotel.ksp` | seleccionada | unavailable | 0 | — | robots_unavailable | 0 | 0 |
| 3 | `https://www.cntraveler.com/activities/paris/musee-rodin` | read_limit | — | — | — | — | — | — |
| 4 | `http://boutique.musee-rodin.fr/en` | read_limit | — | — | — | — | — | — |
| 5 | `http://www.ipl.org/topics/musee-rodin` | read_limit | — | — | — | — | — | — |
| 6 | `https://feverup.com/m/131880` | read_limit | — | — | — | — | — | — |
| 7 | `https://www.songkick.com/venues/2389454` | read_limit | — | — | — | — | — | — |
| 8 | `https://www.artsy.net/rodin` | read_limit | — | — | — | — | — | — |
| 9 | `https://www.france24.com/en/20101014-HenryMoore` | read_limit | — | — | — | — | — | — |
| 10 | `https://www.idref.fr/026549468` | read_limit | — | — | — | — | — | — |
| 11 | `https://www.wikidata.org/wiki/Q650519` | read_limit | — | — | — | — | — | — |
| 12 | `https://www.headout.com/blog/musee-rodin-paris/` | read_limit | — | — | — | — | — | — |
| 13 | `https://www.parishotelsweb.com/pt/near-rodin-museum-332980/` | entity_mismatch | — | — | — | — | — | — |
| 14 | `https://www.festival-cannes.com/en/f/rodin/` | entity_mismatch | — | — | — | — | — | — |
| 15 | `https://www.tiqets.com/fr/billets-musee-rodin-l148619/` | source_policy | — | — | — | — | — | — |

Totales de la ronda. 45 resultados del índice, 45 candidatos, 8 selecciones, 3 GET de contenido, 3 HTTP 200, 5 pasajes sin verificar, 0 citas y 5 consultas de robots sin política disponible.

### Segunda ronda, prioridad del título y deduplicación de listados

#### National Railway Museum · York · 2871 ms

Términos para las facetas de identidad y detalle. museum, railway / collection, opened, history. El índice indicó 8 resultados.

| Orden | URL candidata | Selección o descarte | Robots | GET | HTTP | Motivo de abstención | Pasajes sin verificar | Citas |
|---|---|---|---|---|---|---|---|---|
| 1 | `https://www.atlasobscura.com/places/national-railway-museum` | seleccionada | unavailable | 0 | — | robots_unavailable | 0 | 0 |
| 2 | `https://nrm.org.au/` | seleccionada | allowed | 1 | 200 | locality_unconfirmed | 2 | 0 |
| 3 | `http://railwaymuseum.org.uk/` | read_limit | — | — | — | — | — | — |
| 4 | `http://www.railscot.co.uk/news/15/623` | read_limit | — | — | — | — | — | — |
| 5 | `https://lakeside-lodges.yorkshire-hotel.com/en/` | read_limit | — | — | — | — | — | — |
| 6 | `http://news.bbc.co.uk/1/hi/england/3688208.stm` | read_limit | — | — | — | — | — | — |
| 7 | `http://www.whatdotheyknow.com/request/railway_museum_york` | entity_mismatch | — | — | — | — | — | — |
| 8 | `http://data.bnf.fr/ark:/12148/cb123537119` | entity_mismatch | — | — | — | — | — | — |

#### VanDusen Botanical Garden · Vancouver · 849 ms

Términos para las facetas de identidad y detalle. garden, park / plants, species, acres. El índice indicó 15 resultados.

| Orden | URL candidata | Selección o descarte | Robots | GET | HTTP | Motivo de abstención | Pasajes sin verificar | Citas |
|---|---|---|---|---|---|---|---|---|
| 1 | `https://www.archdaily.com/215855/vandusen-botanical-garden-visitor-centre-perkinswill` | seleccionada | unavailable | 0 | — | robots_unavailable | 0 | 0 |
| 2 | `https://vandusengarden.org/learn/` | seleccionada | allowed | 1 | 200 | entity_unconfirmed | 2 | 0 |
| 3 | `http://vancouver.ca/vandusen/` | read_limit | — | — | — | — | — | — |
| 4 | `https://vandusengarden.org/about/` | read_limit | — | — | — | — | — | — |
| 5 | `http://en.wikipedia.org/wiki/VanDusen_Botanical_Gardens` | read_limit | — | — | — | — | — | — |
| 6 | `https://vandusengarden.org/privacy/` | read_limit | — | — | — | — | — | — |
| 7 | `https://earofnewt.com/tag/vandusen-botanical-garden/` | read_limit | — | — | — | — | — | — |
| 8 | `https://www.cntraveler.com/activities/vancouver/vandusen-botanical-garden` | read_limit | — | — | — | — | — | — |
| 9 | `https://www.tclf.org/vandusen-botanical-garden` | read_limit | — | — | — | — | — | — |
| 10 | `http://vandusengarden.org/` | read_limit | — | — | — | — | — | — |
| 11 | `https://vandusengarden.org/` | read_limit | — | — | — | — | — | — |
| 12 | `https://pbase.com/image/23056348` | entity_mismatch | — | — | — | — | — | — |
| 13 | `https://www.atlasobscura.com/places/vandusen-garden-s-elizabethan-hedge-maze` | entity_mismatch | — | — | — | — | — | — |

#### Sydney Opera House · Sydney · 1580 ms

Términos para las facetas de identidad y detalle. opera, venue / architect, opened, construction. El índice indicó 15 resultados.

| Orden | URL candidata | Selección o descarte | Robots | GET | HTTP | Motivo de abstención | Pasajes sin verificar | Citas |
|---|---|---|---|---|---|---|---|---|
| 1 | `https://en.wikipedia.org/wiki/Sydney_Opera_House` | seleccionada | unavailable | 0 | — | robots_unavailable | 0 | 0 |
| 2 | `https://divinelydelish.com/tag/sydney-opera-house/` | seleccionada | allowed | 1 | 200 | locality_unconfirmed | 1 | 0 |
| 3 | `https://artsandculture.google.com/partner/sydney-opera-house` | read_limit | — | — | — | — | — | — |
| 4 | `https://www.archdaily.com/tag/sydney-opera-house` | read_limit | — | — | — | — | — | — |
| 5 | `https://blog.google/products/maps/sydney-opera-house-sets-sail-on-street/` | read_limit | — | — | — | — | — | — |
| 6 | `http://www.cntraveler.com/activities/sydney/sydney-opera-house` | read_limit | — | — | — | — | — | — |
| 7 | `http://blogs.msdn.com/acoat/sydney-opera-house-hackathon-dec-7-8` | read_limit | — | — | — | — | — | — |
| 8 | `https://motherboard.vice.com/pt/topic/sydney-opera-house` | read_limit | — | — | — | — | — | — |
| 9 | `https://www.theguardian.com/australia-news/sydney-opera-house` | read_limit | — | — | — | — | — | — |
| 10 | `http://thenounproject.com/browse/icons/term/sydney-opera-house/` | read_limit | — | — | — | — | — | — |
| 11 | `https://flic.kr/p/MSQPaP` | read_limit | — | — | — | — | — | — |
| 12 | `https://www.smh.com.au/topic/Sydney-Opera-House-50-6g8n` | read_limit | — | — | — | — | — | — |
| 13 | `https://plus.maths.org/node/8233` | read_limit | — | — | — | — | — | — |
| 14 | `https://judiciary.house.gov/` | entity_mismatch | — | — | — | — | — | — |
| 15 | `http://skyscraperpage.com/cities/` | source_policy | — | — | — | — | — | — |

#### Museum of Science · Boston · 632 ms

Términos para las facetas de identidad y detalle. museum, science / exhibits, planetarium, history. El índice indicó 14 resultados.

| Orden | URL candidata | Selección o descarte | Robots | GET | HTTP | Motivo de abstención | Pasajes sin verificar | Citas |
|---|---|---|---|---|---|---|---|---|
| 1 | `https://en.m.wikipedia.org/wiki/Museum_of_Science_Boston` | seleccionada | unavailable | 0 | — | robots_unavailable | 0 | 0 |
| 2 | `https://player.fm/podcasts/Museum-Of-Science-Boston` | seleccionada | unavailable | 0 | — | robots_unavailable | 0 | 0 |
| 3 | `http://mos.org/give` | read_limit | — | — | — | — | — | — |
| 4 | `https://news.mit.edu/2007/eureka` | read_limit | — | — | — | — | — | — |
| 5 | `https://goo.gl/58pLuv` | read_limit | — | — | — | — | — | — |
| 6 | `https://www.mos.org/visit/map` | read_limit | — | — | — | — | — | — |
| 7 | `https://github.com/scimusmn` | read_limit | — | — | — | — | — | — |
| 8 | `https://www.mos.org/events/mass-stem-week` | read_limit | — | — | — | — | — | — |
| 9 | `https://wyss.harvard.edu/event/march-for-science-boston/` | entity_mismatch | — | — | — | — | — | — |
| 10 | `https://github.com/bccss` | entity_mismatch | — | — | — | — | — | — |
| 11 | `https://www.youtube.com/mfaboston` | entity_mismatch | — | — | — | — | — | — |
| 12 | `https://www.artsy.net/mfaboston` | entity_mismatch | — | — | — | — | — | — |
| 13 | `http://www.youtube.com/watch` | source_policy | — | — | — | — | — | — |
| 14 | `http://news.mit.edu/topic/school-science` | source_policy | — | — | — | — | — | — |

Totales de la ronda. 52 resultados del índice, 50 candidatos, 8 selecciones, 3 GET de contenido, 3 HTTP 200, 5 pasajes sin verificar, 0 citas y 5 consultas de robots sin política disponible.

### Versión publicada, localidad antes de posición en el título

#### Bristol Cathedral · Bristol · 578 ms

Términos para las facetas de identidad y detalle. cathedral, church / history, founded, built. El índice indicó 15 resultados.

| Orden | URL candidata | Selección o descarte | Robots | GET | HTTP | Motivo de abstención | Pasajes sin verificar | Citas |
|---|---|---|---|---|---|---|---|---|
| 1 | `http://en.wikipedia.org/wiki/Bristol_Cathedral_School` | seleccionada | unavailable | 0 | — | robots_unavailable | 0 | 0 |
| 2 | `https://www.youtube.com/@BristolCathedralVideo` | seleccionada | unavailable | 0 | — | robots_unavailable | 0 | 0 |
| 3 | `https://www.idref.fr/124523676` | read_limit | — | — | — | — | — | — |
| 4 | `http://id.loc.gov/rwo/agents/n87815984` | read_limit | — | — | — | — | — | — |
| 5 | `http://iguide.travel/28376532` | read_limit | — | — | — | — | — | — |
| 6 | `https://bristol-cathedral.co.uk/history/` | read_limit | — | — | — | — | — | — |
| 7 | `http://bristol-cathedral.co.uk/` | read_limit | — | — | — | — | — | — |
| 8 | `https://bristol-cathedral.co.uk/worship/` | read_limit | — | — | — | — | — | — |
| 9 | `https://bristol-cathedral.co.uk/visit-us/` | read_limit | — | — | — | — | — | — |
| 10 | `https://bristol-cathedral.co.uk/worship/choir/` | read_limit | — | — | — | — | — | — |
| 11 | `http://www.bristol.ac.uk/news/2012/8292.html` | read_limit | — | — | — | — | — | — |

#### Museo Guggenheim Bilbao · Bilbao · 569 ms

Términos para las facetas de identidad y detalle. museo, arte / arquitecto, exposiciones, edificio. El índice indicó 15 resultados.

| Orden | URL candidata | Selección o descarte | Robots | GET | HTTP | Motivo de abstención | Pasajes sin verificar | Citas |
|---|---|---|---|---|---|---|---|---|
| 1 | `https://guggenheim-bilbao.es/` | seleccionada | unavailable | 0 | — | robots_unavailable | 0 | 0 |
| 2 | `http://es.paperblog.com/museo-guggenheim-bilbao-491848/` | seleccionada | unavailable | 0 | — | robots_unavailable | 0 | 0 |
| 3 | `http://www.guggenheim-bilbao-corp.eus/` | read_limit | — | — | — | — | — | — |
| 4 | `https://tickets.guggenheim-bilbao.eus/` | read_limit | — | — | — | — | — | — |
| 5 | `https://coherentcaustics.com/220107_006bws/` | read_limit | — | — | — | — | — | — |
| 6 | `https://cadenaser.com/audio/1788532825373/` | read_limit | — | — | — | — | — | — |
| 7 | `https://feverup.com/m/796825` | read_limit | — | — | — | — | — | — |
| 8 | `https://www.telesurtv.net/museo-guggenheim-abu-dabi-obras/` | read_limit | — | — | — | — | — | — |
| 9 | `https://www.guggenheim-bilbao.eus/el-edificio` | read_limit | — | — | — | — | — | — |
| 10 | `https://orain.eus/es/tag/guggenheim/` | read_limit | — | — | — | — | — | — |
| 11 | `https://www.guggenheim-bilbao.eus/xxv/` | read_limit | — | — | — | — | — | — |
| 12 | `http://www.guggenheim-bilbao.es/contratacion` | read_limit | — | — | — | — | — | — |
| 13 | `https://www.guggenheim-bilbao.eus/kosmo` | read_limit | — | — | — | — | — | — |
| 14 | `https://www.guggenheim-bilbao.eus/eu/eraikina` | entity_mismatch | — | — | — | — | — | — |
| 15 | `https://www.guggenheim-bilbao.eus/eu/ikasi` | entity_mismatch | — | — | — | — | — | — |

#### Toronto Zoo · Toronto · 1595 ms

Términos para las facetas de identidad y detalle. zoo, wildlife / conservation, animals, species. El índice indicó 15 resultados.

| Orden | URL candidata | Selección o descarte | Robots | GET | HTTP | Motivo de abstención | Pasajes sin verificar | Citas |
|---|---|---|---|---|---|---|---|---|
| 1 | `https://www.torontozoo.com/cat` | seleccionada | allowed | 1 | 200 | entity_unconfirmed | 1 | 0 |
| 2 | `https://www.torontozoo.com/jobs` | duplicate_host | — | — | — | — | — | — |
| 3 | `https://www.airbnb.ca/toronto-zoo-canada/stays` | seleccionada | allowed | 1 | 200 | locality_unconfirmed | 3 | 0 |
| 4 | `https://apps.apple.com/app/toronto-zoo/id6480134622` | read_limit | — | — | — | — | — | — |
| 5 | `http://torontozoo.com/` | read_limit | — | — | — | — | — | — |
| 6 | `http://www.torontozoo.com/app` | read_limit | — | — | — | — | — | — |
| 7 | `https://feverup.com/m/739561` | read_limit | — | — | — | — | — | — |
| 8 | `https://www.torontozoo.com/events` | read_limit | — | — | — | — | — | — |
| 9 | `https://therecord.media/toronto-zoo-warns-decades-cyberattack` | read_limit | — | — | — | — | — | — |

#### The Huntington · San Marino · 735 ms

Términos para las facetas de identidad y detalle. library, museum, garden / history, founded, collections. El índice indicó 15 resultados.

| Orden | URL candidata | Selección o descarte | Robots | GET | HTTP | Motivo de abstención | Pasajes sin verificar | Citas |
|---|---|---|---|---|---|---|---|---|
| 1 | `https://www.kayak.com/San-Francisco-Hotels-Huntington-Hotel.22919.ksp` | seleccionada | unavailable | 0 | — | robots_unavailable | 0 | 0 |
| 2 | `https://lithub.com/the-huntington-has-acquired-eve-babitzs-archive/` | seleccionada | unavailable | 0 | — | robots_unavailable | 0 | 0 |
| 3 | `http://huntington.org/shop` | read_limit | — | — | — | — | — | — |
| 4 | `https://news.theregistrysf.com/tag/hotel-huntington-san-francisco/` | read_limit | — | — | — | — | — | — |
| 5 | `https://www.euronews.com/tag/san-marino` | entity_mismatch | — | — | — | — | — | — |
| 6 | `https://abc7news.com/place/san-marino/` | entity_mismatch | — | — | — | — | — | — |
| 7 | `https://www.insider.com/category/san-marino` | entity_mismatch | — | — | — | — | — | — |
| 8 | `http://en.wikipedia.org/wiki/Sanmarino` | entity_mismatch | — | — | — | — | — | — |
| 9 | `https://www.independent.co.uk/topic/san-marino` | entity_mismatch | — | — | — | — | — | — |
| 10 | `http://www.dw.com/de/san-marino/t-18464943/page-1` | entity_mismatch | — | — | — | — | — | — |
| 11 | `https://w3techs.com/users/technologies/sl-sm-` | entity_mismatch | — | — | — | — | — | — |
| 12 | `https://www.twilio.com/en-us/guidelines/sm/sms` | entity_mismatch | — | — | — | — | — | — |
| 13 | `https://www.abc.net.au/news/topic/san-marino` | entity_mismatch | — | — | — | — | — | — |
| 14 | `https://www.bbc.com/news/topics/cnx753jejwlt` | entity_mismatch | — | — | — | — | — | — |
| 15 | `https://www.theguardian.com/football/sanmarino` | source_policy | — | — | — | — | — | — |

#### Edinburgh Castle · Edinburgh · 691 ms

Términos para las facetas de identidad y detalle. castle, fortress / history, century, royal. El índice indicó 15 resultados.

| Orden | URL candidata | Selección o descarte | Robots | GET | HTTP | Motivo de abstención | Pasajes sin verificar | Citas |
|---|---|---|---|---|---|---|---|---|
| 1 | `https://theweek.com/history/edinburgh-castle-and-scotland-redcoats-reckoning` | seleccionada | unavailable | 0 | — | robots_unavailable | 0 | 0 |
| 2 | `https://en.wikipedia.org/wiki/Edinburgh_Castle` | seleccionada | unavailable | 0 | — | robots_unavailable | 0 | 0 |
| 3 | `https://www.slideshare.net/slideshow/edinburgh-castle/7626457` | read_limit | — | — | — | — | — | — |
| 4 | `https://en.wikipedia.org/wiki/Edinburgh_Castle_(disambiguation)` | read_limit | — | — | — | — | — | — |
| 5 | `https://artsandculture.google.com/entity/edinburgh-castle/m0jpn_` | read_limit | — | — | — | — | — | — |
| 6 | `https://www.edinburghcastle.net.au/` | read_limit | — | — | — | — | — | — |
| 7 | `https://www.thenational.scot/topics/edinburgh-castle/` | read_limit | — | — | — | — | — | — |
| 8 | `https://archive.org/details/edinburghcastleofficialguidesecondedition1948` | read_limit | — | — | — | — | — | — |
| 9 | `https://www.ec-ancoats.com/` | read_limit | — | — | — | — | — | — |
| 10 | `https://en.wikipedia.org/wiki/SS_Edinburgh_Castle` | read_limit | — | — | — | — | — | — |
| 11 | `https://www.airbnb.com/experiences/6731335` | read_limit | — | — | — | — | — | — |
| 12 | `https://www.bbc.com/news/videos/cl7y40gl179o` | read_limit | — | — | — | — | — | — |
| 13 | `https://news.bbc.co.uk/news/videos/cl7y40gl179o` | read_limit | — | — | — | — | — | — |
| 14 | `https://en.wikipedia.org/wiki/Castle_Rock_(Edinburgh)` | read_limit | — | — | — | — | — | — |
| 15 | `https://en.wikipedia.org/wiki/Edinburgh` | read_limit | — | — | — | — | — | — |

#### Mercado de San Miguel · Madrid · 618 ms

Términos para las facetas de identidad y detalle. mercado, gastronomía / historia, siglo, construcción. El índice indicó 5 resultados.

| Orden | URL candidata | Selección o descarte | Robots | GET | HTTP | Motivo de abstención | Pasajes sin verificar | Citas |
|---|---|---|---|---|---|---|---|---|
| 1 | `https://en.wikipedia.org/wiki/Market_of_San_Miguel` | seleccionada | unavailable | 0 | — | robots_unavailable | 0 | 0 |
| 2 | `https://en.wikipedia.org/wiki/Mercado_de_Campo_de_Ourique` | duplicate_host | — | — | — | — | — | — |
| 3 | `https://en.wikipedia.org/wiki/Mahou-San_Miguel` | entity_mismatch | — | — | — | — | — | — |
| 4 | `https://en.wikipedia.org/wiki/Chueca,_Madrid` | entity_mismatch | — | — | — | — | — | — |
| 5 | `https://www.cntraveler.com/shops/madrid/mercado-san-anto-n` | entity_mismatch | — | — | — | — | — | — |

Totales de la ronda. 80 resultados del índice, 70 candidatos, 11 selecciones, 2 GET de contenido, 2 HTTP 200, 4 pasajes sin verificar, 0 citas y 9 consultas de robots sin política disponible.
