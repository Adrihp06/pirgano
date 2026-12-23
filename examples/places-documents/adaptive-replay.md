# Places y seguimiento adaptativo frente a 2351ad4

## Qué se incorporó

Se consultó la documentación pública sin usar servicios de pago.
[Microlink data](https://microlink.io/docs/api/parameters/data) describe
extracción declarativa mediante selectores y atributos. Aquí se usan estructuras
HTML fijas y visibles para evitar ejecutar instrucciones del publicador.
[Firecrawl Search](https://docs.firecrawl.dev/features/search) separa los
resultados del índice del contenido que se obtiene al descargar las páginas.
En Places el cuerpo, los enlaces y los datos del publicador proceden de cada
página final. Las vistas previas quedan en candidatos.
[Crawl4AI Adaptive Crawling](https://docs.crawl4ai.com/core/adaptive-crawling/)
usa suficiencia de información para decidir cuándo seguir. Aquí se comprueba
si falta una faceta y si existe un enlace del mismo origen con una frase
solicitada en su texto. No se calcula confianza estadística.

## Qué ocurrió con robots

Las 19 incidencias del [informe anterior](public-replay.md) corresponden a
15 orígenes distintos, incluyendo protocolos distintos. Las latencias
históricas de página fueron de 124 a 629 ms. El JSON anterior no guardaba
el estado HTTP de robots. Para aislar la causa se pidió **solo** robots una
vez por origen con el cliente protegido de la aplicación, sin seguir saltos,
sin reintentar rechazos y sin descargar los artículos. La tabla describe
respuestas posteriores, no una reconstrucción de los bytes históricos.

| Respuesta actual | Orígenes | Rutas históricas | Resultado |
|---|---:|---:|---|
| 301 | 4 | 4 | Se mantiene el bloqueo |
| 403 | 1 | 1 | Se mantiene el bloqueo |
| 200 text/plain | 10 | 14 | El analizador anterior rechazaba los diez archivos completos |

Se reprodujeron los diez textos localmente con ambos analizadores y las
14 rutas originales. Las 14 quedaron permitidas para el agente de la
aplicación con las reglas actuales. Esta prueba solo evalúa políticas.
No demuestra que los artículos se puedan descargar o citar. Se conservaron
los grupos de otros productos con espacios, versiones o sufijo comodín
inequívoco. Las prohibiciones que empiezan por asterisco se aplican como
patrones completos incluso frente a un permiso en empate. Una identificación
ambigua del propio agente, una ruta mal formada, un cuerpo no textual y una
respuesta no disponible continúan cerrando el acceso.

En 2351ad4 la comprobación de ámbito de Fetcher ocurría después de elegir
los candidatos. No se podía deducir una exclusión de un ejecutor externo.
Ahora el operador puede indicar `documents.excluded_publisher_hosts`. El
filtro se aplica antes de asignar plazas y en el cliente HTTP. Las reglas
de acceso mantenidas fuera del proceso deben comunicarse a esa configuración.
No se inspeccionaron destinos ni artefactos de la prueba ciega. Una respuesta
HTTP completa por sí sola no determina la causa de los nueve fallos comunicados.

## Antes y después en red aislada

Usar el script de esta revisión con cada binario desde la raíz en Linux.
Sustituir `updated` por `old` para 2351ad4. El modo antiguo omite la nueva
clave de exclusión, que ese binario no reconoce.

```sh
PIRGANO_FIXTURE_ADAPT=1 PIRGANO_FIXTURE_BUILD=updated PIRGANO_FIXTURE_BIN=target/debug/pirgano \
  unshare --user --map-current-user --net --mount --propagation private --keep-caps \
  sh -ec 'ip link set lo up && python3 examples/places-documents/locality-replay.py'
```

Índice, DNS y publicadores simulados, CLI y cliente HTTP reales. Los 15
controles usan un lugar inventado con variaciones de política, enlaces y
estructura. El recuento incluye pasajes duplicados entre solicitudes distintas.

| Métrica | 2351ad4 | Actual |
|---|---:|---:|
| GET de contenido con cuerpo | 14 | 15 |
| Pares visibles de etiqueta y valor con origen, sin verificar | 0 | 4 |
| Pasajes sin verificar | 13 | 15 |
| Citas aceptadas por el verificador | 14 | 16 |
| Solicitudes con todas las facetas cubiertas | 6 | 7 |

El control negativo de enlaces irrelevantes pierde una cita anterior al
evitar una página que solo coincidía por la ruta o por palabras dispersas.
Se recupera una segunda lectura tras una denegación de robots en otro origen.
Un candidato excluido deja sitio a una alternativa sin enviarle siquiera una
consulta de robots. Los controles de prohibición, redirección, 403, formato,
sintaxis y tiempo agotado siguen sin GET de contenido. Los campos visibles
de tabla y lista se registran con URL, etiqueta, valor y elemento. No se
promueven a citas ni se consideran prueba de localidad.

## Pruebas independientes con Internet

Consultas por nombre y localidad con facetas, sin URL inicial, dos plazas,
3 s y al menos 3,6 s de separación. Configuración de [lectura pública](public.toml)
con exclusión de los orígenes del 403 y del desafío observados previamente.
Solo HTTP estático. No se usó Chromium. Se cuentan intentos de GET por
separado de respuestas y cuerpos con texto. Los tiempos son del flujo interno
y pueden incluir unos milisegundos de propagación del vencimiento. Se omiten
parámetros, fragmentos, textos y datos de usuario. Los destinos son distintos
entre rondas y no permiten inferir una mejora causal de cobertura real.

### Versión intermedia

| Lugar y tiempo (ms) | Índice | URL seleccionada o comprobada | Robots | GET | HTTP | Caracteres | Pasajes sin verificar | Citas | Decisión |
|---|---:|---|---|---:|---|---:|---:|---:|---|
| Bletchley Park · 1348 | 8 | `https://artsandculture.google.com/partner/bletchley-park` | 200 parsed | 1 | 200 | 2354 | 2 | 0 | locality_unconfirmed |
| The Postal Museum · 3002 | 15 | `https://artsandculture.google.com/partner/british-postal-museum` | 200 parsed | 1 | 200 | 1218 | 2 | 0 | locality_unconfirmed |
| The Postal Museum · 3002 | 15 | `https://ftrc.blog/tag/postal-museum/` | 200 parsed | 1 | — | 0 | 0 | 0 | timeout |
| Kelvingrove Art Gallery and Museum · 1002 | 0 | — | — | 0 | — | 0 | 0 | 0 | deadline |
| Monterey Bay Aquarium · 1002 | 0 | — | — | 0 | — | 0 | 0 | 0 | deadline |
| Casa Batlló · 823 | 15 | `https://ticketshop.barcelona/casabatllo.html` | 200 parsed | 1 | 200 | 4300 | 1 | 0 | locality_unconfirmed |
| Casa Batlló · 823 | 15 | `http://www.casabatllo.cat/` | 301 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |
| The Bowes Museum · 1001 | 0 | — | — | 0 | — | 0 | 0 | 0 | deadline |
| Jane Austen’s House · 2143 | 15 | `http://www.visitsoutheastengland.com/things-to-do/jane-austens-house-p1142801` | 301 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |
| Jane Austen’s House · 2143 | 15 | `https://www.historyhit.com/locations/jane-austens-house/` | 200 parsed | 1 | 200 | 4291 | 2 | 0 | locality_unconfirmed |
| Jane Austen’s House · 2143 | 15 | `https://www.historyhit.com/contact` (interna) |  cached | 1 | 301 | 0 | 0 | 0 | redirect_policy |
| Beamish Museum · 671 | 15 | `http://en.wikipedia.org/wiki/Beamish_Museum` | 301 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |
| Beamish Museum · 671 | 15 | `https://co-curate.ncl.ac.uk/beamish-museum/` | 301 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |
| The Tank Museum · 1002 | 0 | — | — | 0 | — | 0 | 0 | 0 | deadline |
| National Coal Mining Museum · 1545 | 15 | `https://www.bbc.com/news/articles/cr43n7r7pyyo` | 200 parsed | 1 | 200 | 3139 | 1 | 0 | locality_unconfirmed |
| National Coal Mining Museum · 1545 | 15 | `https://www.bbc.com/news/articles/c8r440vrlx75o` (interna) |  cached | 1 | 200 | 4794 | 0 | 0 | entity_unconfirmed |

Totales de la ronda. 10 consultas, 83 resultados, 11 selecciones, 8 GET, 7 respuestas, 6 textos, 8 pasajes, 0 citas, 0 campos, 179 enlaces, 2 internos.

### Frase completa en texto visible

| Lugar y tiempo (ms) | Índice | URL seleccionada o comprobada | Robots | GET | HTTP | Caracteres | Pasajes sin verificar | Citas | Decisión |
|---|---:|---|---|---:|---|---:|---:|---:|---|
| Hepworth Wakefield · 1240 | 15 | `https://hepworthwakefield.org/shop` | 200 parsed | 1 | 301 | 0 | 0 | 0 | redirect_policy |
| Hepworth Wakefield · 1240 | 15 | `https://www.theartnewspaper.com/keywords/hepworth-wakefield` | 404 absent | 1 | 200 | 140 | 0 | 0 | locality_unconfirmed |
| Black Country Living Museum · 1002 | 0 | — | — | 0 | — | 0 | 0 | 0 | deadline |
| Durham Cathedral · 1001 | 0 | — | — | 0 | — | 0 | 0 | 0 | deadline |
| Royal Botanic Garden Edinburgh · 709 | 15 | `https://www.heraldscotland.com/topics/royal-botanic-garden-edinburgh/` | 200 invalid_policy | 0 | — | 0 | 0 | 0 | robots_unavailable |
| Royal Botanic Garden Edinburgh · 709 | 15 | `https://rbge.org.uk/` | 302 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |
| Royal Yacht Britannia · 683 | 15 | `http://www.telegraph.co.uk/royal-yacht-britannia/` | 301 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |
| Royal Yacht Britannia · 683 | 15 | `http://royalyachtbritannia.co.uk/` | 301 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |
| The Roman Baths · 1001 | 0 | — | — | 0 | — | 0 | 0 | 0 | deadline |
| San Diego Zoo · 2653 | 15 | `https://www.cntraveler.com/activities/san-diego/san-diego-zoo` | 200 parsed | 1 | 200 | 2403 | 4 | 0 | locality_unconfirmed |
| San Diego Zoo · 2653 | 15 | `https://www.airbnb.com/san-diego-zoo-ca/stays/pools` | 200 parsed | 1 | 200 | 836 | 2 | 0 | locality_unconfirmed |
| Georgia Aquarium · 866 | 15 | `https://www.cntraveler.com/activities/atlanta/georgia-aquarium` | 200 parsed | 1 | 302 | 0 | 0 | 0 | redirect_policy |
| Georgia Aquarium · 866 | 15 | `https://randomwire.com/georgia-aquarium/` | 200 parsed | 1 | 200 | 2407 | 3 | 0 | locality_unconfirmed |
| Chester Zoo · 1701 | 15 | `https://en.wikipedia.org/wiki/Chester_Zoo` | 200 parsed | 1 | 200 | 1066 | 4 | 0 | locality_unconfirmed |
| Chester Zoo · 1701 | 15 | `https://www.airbnb.com/chester-zoo-england/stays` | 200 parsed | 1 | 200 | 702 | 4 | 0 | locality_unconfirmed |
| British Museum · 1002 | 0 | — | — | 0 | — | 0 | 0 | 0 | deadline |
| Seattle Aquarium · 1844 | 15 | `https://www.xprize.org/partners/seattle-aquarium` | 200 parsed | 1 | 200 | 640 | 1 | 0 | locality_unconfirmed |
| Seattle Aquarium · 1844 | 15 | `https://www.seattletimes.com/seattle-news/seattle-aquarium-lays-off-12-employees/` | 200 parsed | 1 | 200 | 3002 | 1 | 0 | locality_unconfirmed |
| Science World · 1429 | 15 | `https://www.cntraveler.com/activities/vancouver/science-world` | 200 parsed | 1 | 200 | 3669 | 3 | 0 | locality_unconfirmed |
| Science World · 1429 | 15 | `https://www.scienceworld.ca/about/` | 200 parsed | 1 | 200 | 4068 | 3 | 0 | locality_unconfirmed |
| National Library of Wales · 2730 | 15 | `https://github.com/LlGC-NLW` | 200 parsed | 1 | 200 | 4644 | 1 | 0 | locality_unconfirmed |
| National Library of Wales · 2730 | 15 | `https://github.com/about` (interna) |  cached | 1 | 200 | 2735 | 1 | 0 | entity_unconfirmed |

Totales de la ronda. 13 consultas, 135 resultados, 18 selecciones, 14 GET, 14 respuestas, 12 textos, 27 pasajes, 0 citas, 4 campos, 373 enlaces, 1 internos.

### Versión publicada con alcance del enlace

| Lugar y tiempo (ms) | Índice | URL seleccionada o comprobada | Robots | GET | HTTP | Caracteres | Pasajes sin verificar | Citas | Decisión |
|---|---:|---|---|---:|---|---:|---:|---:|---|
| Vancouver Aquarium · 863 | 10 | `https://www.cbc.ca/1.3991267` | 200 parsed | 1 | 301 | 0 | 0 | 0 | redirect_policy |
| Tate Modern · 785 | 15 | `https://www.e-architect.com/london/tate-modern` | 200 parsed | 1 | 200 | 3844 | 3 | 0 | locality_unconfirmed |
| Tate Modern · 785 | 15 | `http://observer.com/tag/tate-modern` | 301 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |
| Alhambra · 1262 | 15 | `https://www.alhambra.org/` | 200 parsed | 1 | 200 | 4315 | 2 | 0 | locality_unconfirmed |
| Alhambra · 1262 | 15 | `http://madamepickwickartblog.com/tag/alhambra-granada/` | 301 redirect | 0 | — | 0 | 0 | 0 | robots_unavailable |
| Alhambra · 1262 | 15 | `https://www.alhambra.org/mapa-virtual-alhambra.html` (interna) |  cached | 1 | 200 | 4308 | 3 | 0 | locality_unconfirmed |

Totales de la ronda. 3 consultas, 40 resultados, 5 selecciones, 4 GET, 4 respuestas, 3 textos, 8 pasajes, 0 citas, 0 campos, 96 enlaces, 1 internos.

## Límites observados y seguimiento

Los dos primeros enlaces reales siguieron una ruta comercial que devolvió
301 y un titular ajeno que contenía palabras dispersas de una misma frase.
Exigir la frase completa evitó ese patrón, pero una tercera lectura siguió
la navegación general de la plataforma que alojaba el perfil. En la versión
publicada, desde una página profunda se exige además una ruta descendiente,
una referencia a la entidad en el enlace o un dominio que contenga su nombre.
Una reproducción local aislada con los enlaces de las tres páginas, cuerpo
sintético y dominio sustituido, produjo tres segundas lecturas con 2351ad4 y
ninguna con el binario publicado. No se repitieron esas consultas externas.
Los controles de descendiente y navegación global cubren las dos direcciones.

La última ronda se detuvo al observar un enlace interno con respuesta 200.
Para Alhambra en Granada, el índice devolvió 15 resultados. La portada
seleccionada devolvió 200 y un segundo origen devolvió 301 en robots.
La plaza se destinó al enlace «Visita virtual» de la portada, cuya etiqueta
coincidía con la faceta de visita. Se comprobó la ruta con la política ya
obtenida y se descargó el mapa del mismo origen con otro 200. Las dos páginas
produjeron 8623 caracteres de texto y cinco pasajes sin localidad confirmada
en 1262 ms internos, 1371 ms con el arranque. No se siguieron redirecciones.

Los cuatro campos de la segunda ronda proceden de una tabla de la página
de Chester Zoo. Incluyen ubicación, animales, visitantes y exposiciones.
Se conservan sin verificar. La coincidencia parcial de etiquetas también
puede traer campos relacionados pero distintos del dato solicitado.
Persisten páginas de alojamientos y agregadores. Ninguna ronda real logró
una cita editorial verificada. La extracción de un cuerpo y de sus campos
no establece por sí sola el lugar al que se refiere cada pasaje.
