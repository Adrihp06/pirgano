# Descubrimiento por título desde nombre y localidad

La lectura pública de `a9bcf93` solo podía elegir páginas procedentes de Mwmbl. Una búsqueda alternativa en el mismo índice tampoco garantiza cobertura. Probé una segunda vía sin otra consulta a un buscador. Un operador puede autorizar una colección de artículos con rutas estables por título. El cliente no elige el servidor. No hay reglas por lugar, dominio ni idioma en el código de resolución.

Usé la convención de [URL corta de MediaWiki](https://www.mediawiki.org/wiki/Manual:Short_URL) y añadí un contacto de proyecto al identificador de las lecturas documentales siguiendo la [política de identificación de Wikimedia](https://foundation.wikimedia.org/wiki/Policy:Wikimedia_Foundation_User-Agent_Policy). El producto para robots sigue siendo `pirgano`. La vía es opcional, con dos plazas, sin fuentes explícitas y con la configuración de [lectura pública](public.toml). La prueba añadió esta tabla al segundo binario.

```toml
[documents.public_title_bases]
en = "https://en.wikipedia.org/wiki/"
es = "https://es.wikipedia.org/wiki/"
```

El nombre forma un segmento de ruta sin parámetros. El idioma explícito selecciona un prefijo. La localidad sigue siendo obligatoria para el flujo público y la verificación. Una URL calculada no inventa título, texto ni pertenencia geográfica. Las páginas de desambiguación y los homónimos pueden consumir una plaza.

## Comparación viva

Fijé los [ocho casos](fixtures/title-sample.json) antes de consultar, con SHA-256 `d53fbe843ad5ae6980190e23dd07b4a28ddb8a903dbe33e4c19588357b7fa325`. Los lugares son conocidos y la muestra favorece la cobertura enciclopédica. No mide la cobertura de comercios pequeños ni de nombres poco frecuentes.

Primero se ejecutó la referencia y después la versión con prefijos en el mismo orden. CLI de depuración, HTTP sin Chromium, sin claves, catálogos ni facetas, dos documentos, 3000 ms y cuatro segundos de pausa entre procesos. Se mantuvieron las exclusiones previas y se añadieron los dominios que rechazaron el acceso. Las respuestas de red y la disponibilidad del índice varían entre tandas.

Conté como útil un lugar con un dato específico del cuerpo descargado sobre su historia, función, colección o dirección. Excluí las meras coordenadas de navegación, títulos, fotos sin descripción, listas de homónimos y menciones de otros lugares. La clasificación es manual y posterior. Los datos siguientes describen lo encontrado en los textos, sin validación independiente de su exactitud.

| Medida en ocho consultas | Referencia | Con prefijos |
|---|---:|---:|
| Índices iniciales completados | 7 | 8 |
| Resultados brutos del índice, incluidas variantes | 97 | 112 |
| Candidatos devueltos | 94 | 115 |
| GET de contenido | 11 | 15 |
| HTTP 200 | 8 | 14 |
| Textos | 5 | 11 |
| Lugares con dato útil en el cuerpo | 3 | 7 |
| Pasajes sin verificar | 2 | 9 |
| Lugares con pasaje útil | 2 | 4 |
| Citas verificadas y fichas | 0 | 0 |
| Tiempo externo mediano y máximo en ms | 2554,5 / 2928 | 2485,5 / 2901 |
| RSS máximo por proceso, mediana y máximo en KiB | 68576 / 78068 | 76748 / 96728 |

Se midió el tiempo de proceso con reloj monotónico y el pico de memoria de cada CLI con `wait4` en Linux. La diferencia de medianas de memoria es +8172 KiB. La simultaneidad y los documentos más extensos pueden influir. No se midió memoria de un servidor persistente.

| Caso | Tiempo externo antes y después en ms | Cuerpo útil antes y después | Procedencia y diagnóstico |
|---|---:|---|---|
| Sídney | 2928 / 2900 | No / Sí | [Apertura de la ópera](https://en.wikipedia.org/wiki/Sydney_Opera_House) en 1973, también en pasaje. La misma URL agotó el plazo antes |
| Lima | 2918 / 2074 | No / Sí | [Fundación en 1959 e inauguración en 1961](https://es.wikipedia.org/wiki/Museo_de_Arte_de_Lima) en tabla. El otro museo era de Almería y se descartó en ambas rondas |
| Londres | 1983 / 2901 | Sí / Sí | [Colección de arte y diseño](https://www.cntraveler.com/activities/london/victoria-and-albert-museum) en pasaje en ambas. La nueva ruta agotó el plazo |
| Madrid | 2915 / 2897 | No / Sí | [Superficie de 118 hectáreas](https://es.wikipedia.org/wiki/Parque_del_Retiro) en tabla. El pasaje solo recogió coordenadas |
| Ámsterdam | 1606 / 2055 | No / Sí | [Dirección en Museumstraat](https://en.wikipedia.org/wiki/Rijksmuseum) en pasaje y [otra guía](https://www.amsterdamtips.com/rijksmuseum). El índice falló antes y después encontró también el artículo |
| Ciudad de México | 2574 / 1044 | Sí / Sí | [Historia de la construcción](https://mymodernmet.com/es/palacio-bellas-artes/) solo en cuerpo en ambas. La nueva página era de desambiguación |
| San Francisco | 2535 / 2900 | No / No | [Foto sin descripción útil](https://andrewingram.net/photography/01a2392e-5594-73db-b61e-dd0c17184871), rechazo previo de otro editor y plazo agotado en la ruta nueva |
| Montevideo | 1788 / 1658 | Sí / Sí | [Uso deportivo en maltés](https://mt.wikipedia.org/wiki/Estadio_Centenario) y [en español](https://es.wikipedia.org/wiki/Estadio_Centenario), ambos con pasaje |

Seis rutas no figuraban en los resultados simultáneos de Mwmbl y dos coincidieron con el índice. Las ocho recibieron HTTP 200. Dos agotaron el plazo antes de producir texto y una fue de desambiguación. Cinco aportaron datos útiles. La ganancia viva fue de cuatro lugares sin pérdidas. Solo Lima y Madrid son ganancias con una URL ausente del índice simultáneo. Sídney y Ámsterdam dependen también del tiempo o disponibilidad. Ningún texto equivocado se convirtió en cita. Los nueve pasajes incluyen coordenadas y dos versiones de la descripción del estadio. No se cuentan como nueve datos distintos.

En la referencia hubo tres tiempos agotados tras HTTP 200, dos redirecciones de contenido rechazadas, un rechazo de acceso y cinco barreras de robots contando dos comprobaciones desplazadas. Con prefijos hubo tres tiempos agotados tras HTTP 200, una redirección de contenido y dos barreras de robots contando una desplazada. El cambio no toca la verificación ni la extracción temporal. Las tablas de Lima y Madrid siguen perdiendo datos al generar pasajes.

## Comparación aislada

En loopback ambos binarios recibieron las mismas listas ya procesadas de la primera ronda, incluida la lista vacía. Se simuló HTTPS con el mismo conjunto de cuerpos disponibles en cualquiera de las rondas, reconstruidos en párrafos a partir del Markdown truncado. No se conservó ni reprodujo el DOM original. Los recursos sin texto no aportaron datos y las políticas de los editores simulados no representan sus políticas reales.

La referencia produjo seis textos y cuatro lugares útiles, incluido Sídney. La nueva versión produjo nueve textos y siete lugares útiles. Ganó Lima, Madrid y Ámsterdam sin pérdidas útiles. Perdió la foto sin descripción de San Francisco. Ambas quedaron en cero citas. Esta comparación separa cobertura de variaciones de latencia, pero solo incluye los cuerpos observados.

Otros 18 controles sintéticos cubrieron un índice vacío, una URL duplicada con una sola descarga, municipio incompatible, entidad ajena, robots, desactivación, exclusión, permisos más estrechos, idioma, límite y rutas inválidas. Con índice vacío solo el nuevo binario obtuvo la cita sintética con localidad explícita. Los dos conservaron la cita de la URL duplicada. No hubo citas en los negativos.

```sh
PIRGANO_FIXTURE_TITLE=1 PIRGANO_FIXTURE_BUILD=aftertitle \
PIRGANO_FIXTURE_BIN=target/debug/pirgano \
unshare --user --map-current-user --net --mount --propagation private --keep-caps \
  sh -ec 'ip link set lo up && python3 examples/places-documents/locality-replay.py'
```

Para la referencia se usa el mismo guion con `beforetitle` y la ruta al binario de `a9bcf93`.
