# Desambiguación y tablas de lugares

Se comparó el ejecutable de `26900a2` con el del PR. El objetivo fue conservar
una alternativa local cuando un título conduce a una lista, y recuperar pares
de etiqueta y valor con una procedencia que se pueda auditar. El plazo por
consulta fue de 3 s, con dos plazas de lectura y sin facetas expresas.

## Comparación controlada

Desde la raíz, con los dos ejecutables compilados con
`--no-default-features --features web-engines,scrape`, ejecutar una vez
por binario cambiando `aftertable` por `beforetable` para la base.
El programa de prueba exige una red aislada. El índice, las políticas y las
páginas son sintéticos y se sirven por bucle local. Cada ejecución deja la
ruta a las peticiones, visitas y respuestas en la primera línea de salida.

```sh
PIRGANO_FIXTURE_TABLE=1 PIRGANO_FIXTURE_BUILD=aftertable \
PIRGANO_FIXTURE_BIN=target/debug/pirgano \
unshare --user --map-current-user --net --mount --propagation private --keep-caps \
sh -ec 'ip link set lo up && python3 examples/places-documents/locality-replay.py'
```

| Medida en 28 casos iguales | Base | Final |
|---|---:|---:|
| Envíos de contenido | 29 | 30 |
| Listas detectadas de cuatro | 0 | 4 |
| Tablas identificadas / filas | 0 / 0 | 9 / 18 |
| Pasajes sin verificar | 19 | 2 |
| Citas útiles / falsas | 0 / 0 | 2 / 0 |
| Mediana / máximo de proceso en ms | 85 / 89 | 85,5 / 536 |

Ambas citas proceden de una página de destino que declara el lugar y la
localidad. En un caso se conserva el resultado local del índice y en otro
se usa el enlace de la lista. Ninguna cita anterior se perdió. Ocho tablas
aportaron un valor adicional a la ciudad y una solo la ciudad. No se
observó ningún valor de otra sede en la tabla resultante. La caída en
pasajes incluye años que ahora figuran como filas y años descartados
por conflictos. Los 28 escenarios comparten un nombre ficticio y prueban
variaciones de estructura e idioma, sin estimar precisión poblacional.

La prueba mantiene el texto de una mención incidental, exige una única
etiqueta local para navegar y rechaza dos destinos distintos o un enlace
externo. Las filas en inglés, español, francés y alemán incluyen pruebas con
país, dirección, celdas ocultas, tablas anidadas, leyendas repetidas,
grupos, nombres y sedes incompatibles. En el caso de las dos tablas se
conserva solo la ciudad de la primera. El año de la segunda queda fuera.
Los números de fila identifican el DOM visible filtrado y pueden diferir de
los de la página original. El valor se conserva como texto visible con
espacios normalizados. La tabla no completa facetas.

## Tráfico real

Se fijaron [ocho consultas](fixtures/table-sample.json) antes de empezar.
Se usó HTTP estático, Mwmbl sin clave y un prefijo de títulos público de
Wikipedia por idioma, con lectura pública habilitada, exclusiones previas,
robots y cuatro segundos entre procesos. OSM, Wikidata, motores web y
Chromium permanecieron desactivados. Los resultados del índice y los tiempos
de red variaron. Estos datos miden el flujo completo y no aíslan el efecto
del código.

| Medida | Base | Primer candidato |
|---|---:|---:|
| Envíos HTTP de contenido | 12 | 13 |
| Páginas con texto | 10 | 9 |
| Pasajes sin verificar | 14 | 9 |
| Listas marcadas | 0 | 1 |
| Tablas completas con ámbito | 0 | 0 |
| Citas útiles / falsas | 0 / 0 | 0 / 0 |
| Mediana / máximo de proceso en ms | 2002 / 2899 | 1859,5 / 2904 |
| RSS máximo en KiB | 75672 | 76336 |

La lista de Central Station pasó a ser solo navegación. El perfil de Glasgow
agotó su plazo en la segunda ejecución. En Palacio Real el cuerpo genérico
siguió sin resolver el lugar, aunque se recuperó otro texto de archivo.
Gran Teatro devolvió 404. El museo de Madrid y el de Edimburgo mantuvieron
texto sin cita. Se perdió un resultado de alojamiento sin datos del museo.
El filtro inicial también eliminó tres pistas históricas con leyenda propia.
Por ello el binario final permite conservar un año aislado con su etiqueta,
leyenda y URL como pasaje sin verificar cuando falla el análisis completo.

Se repitieron solo los tres casos afectados con el ejecutable final,
excluyendo además los hosts con redirecciones rechazadas. Las tres consultas
produjeron cinco textos, una pista histórica, cero tablas completas y cero
citas. No se mezclan estos resultados con la serie anterior.

| Caso | Tiempo en ms | Comparación con la base |
|---|---:|---|
| Estadio de la Cerámica | 1603 | El índice agotó su plazo y faltó la fuente secundaria que aportaba la pista. |
| Museum of Liverpool | 2395 | Se recuperó el texto y se perdió la pista. La ubicación visible incluye una dirección compleja. |
| Museum of Vancouver | 1984 | Se conservó la misma pista de fundación con título, etiqueta, valor y [URL de origen](https://en.wikipedia.org/wiki/Museum_of_Vancouver). |

RSS máximo de esta comprobación de tres consultas, 73212 KiB. Las dos
pérdidas de pistas frente a la base siguen abiertas. Una ocurrió en el
descubrimiento y la otra en la extracción. Ninguna era una cita.

Las listas sin marcador explícito pueden pasar inadvertidas. La navegación
depende de los enlaces visibles devueltos y se omite si el texto está
truncado. El reconocimiento de tablas exige encabezado coincidente,
localidad compatible y etiquetas reconocidas. Tablas con mapas, provincias,
varias secciones o valores con formato complejo pueden quedar fuera.
No se demostró un aumento de citas reales.
