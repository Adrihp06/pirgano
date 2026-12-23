# Comparación de Places con 3 y 15 segundos

El modo ampliado recuperó un pasaje útil para un lugar adicional y cambió
la información de otro. **Ninguna de las 16 consultas reales produjo una
cita verificada o una ficha.** Mantendría 3 s por defecto.

## Tráfico real del mismo ejecutable

Se fijaron [ocho lugares](fixtures/clock-sample.json) antes de consultar.
Cada entrada contiene nombre, localidad e idioma. Se usaron dos documentos,
sin URL inicial ni facetas, con `refresh: true`, proceso y directorio de
caché nuevos por consulta y cuatro segundos de separación. El modo rápido
fue primero en las filas 1, 4, 5 y 8. El resto empezó en modo ampliado.
Se emplearon HTTP estático, Mwmbl sin clave y prefijos públicos de artículos
en inglés y español, con las exclusiones previas del operador, permisos
y robots. Chromium, OSM, Wikidata y motores web adicionales quedaron
desactivados. No se envió contenido de las páginas a otro servicio.

Se contó un lugar cuando un pasaje describe la entidad, ubicación, función
o historia identificable en contexto. Se excluyeron enlaces, listados y
menciones sueltas. Es una valoración manual de utilidad, sin validación
externa de cada afirmación. Los enlaces indican la procedencia del texto.

| Lugar | 3 s, ms | 15 s, ms | Lectura de los pasajes |
|---|---:|---:|---|
| [Museo de Altamira](https://es.wikipedia.org/wiki/Museo_de_Altamira) | 1831 | 1543 | Ambos mencionan la cueva. Sin dato atribuible al museo. |
| [Royal Albert Hall](https://en.wikipedia.org/wiki/Royal_Albert_Hall) | 2899 | 3242 | Misma descripción. La noticia adicional no aporta un dato estable. |
| [Mercado de la Ribera](https://es.wikipedia.org/wiki/Mercado_de_la_Ribera) | 766 | 723 | Tipo y ubicación en ambos. |
| [National Maritime Museum](https://en.wikipedia.org/wiki/National_Maritime_Museum) | 2518 | 2131 | Misma pista histórica, dependiente del contexto del artículo. |
| [Teatro de la Zarzuela](https://es.wikipedia.org/wiki/Teatro_de_la_Zarzuela) | 2436 | 1808 | Mismo pasaje de inauguración. |
| [Kew Gardens](https://en.wikipedia.org/wiki/Kew_Gardens) | 2909 | 4036 | La [guía](https://www.britainexpress.com/London/kew.htm) rápida describe el entorno. El modo ampliado recuperó el artículo y una pista de fundación, pero perdió la guía. |
| [Puente de Triana](https://es.wikipedia.org/wiki/Puente_de_Triana) | 1864 | 1888 | Nombre alternativo y río en ambos. |
| [Art Gallery of Ontario](https://en.wikipedia.org/wiki/Art_Gallery_of_Ontario) | 2916 | 3362 | El modo rápido solo obtuvo un listado. El ampliado añadió tipo y ubicación. |

| Medida | 3 s | 15 s |
|---|---:|---:|
| Lugares con pasaje útil | 6 | 7 |
| Envíos de contenido / textos | 13 / 10 | 12 / 12 |
| Pasajes sin verificar | 14 | 16 |
| Citas válidas / falsas / fichas | 0 / 0 / 0 | 0 / 0 / 0 |
| Saltos internos / tablas comparables | 0 / 0 | 0 / 0 |
| Mediana / máximo de proceso en ms | 2477 / 2916 | 2009,5 / 4036 |
| RSS máximo del proceso en KiB | 82292 | 89352 |

Tres lecturas rápidas agotaron el plazo. Dos consultas ampliadas agotaron el
límite propio del índice, cercano a 1,7 s. El plazo del flujo no modifica
los límites internos de transporte. La red, los resultados y las cachés
remotas pueden variar. El modo ampliado también cambia la longitud del
texto retenido. Esta única ronda no permite inferir una mejora de velocidad
ni atribuir la ganancia únicamente al tiempo de espera.

## Comparación aislada con el binario de 1fe8dd1

Se ejecutaron los dos binarios con idénticas peticiones ante servidores
sintéticos con una red de bucle local. Para reproducir, compilar cada
versión con `--no-default-features --features web-engines,scrape` y usar
el guion actualizado. Para la base cambiar `afterclock` por `beforeclock`.

```sh
PIRGANO_FIXTURE_CLOCK=1 PIRGANO_FIXTURE_BUILD=afterclock \
PIRGANO_FIXTURE_BIN=target/debug/pirgano \
unshare --user --map-current-user --net --mount --propagation private --keep-caps \
sh -ec 'ip link set lo up && python3 examples/places-documents/locality-replay.py'
```

Las 19 peticiones produjeron cuatro citas en la base y seis en el nuevo
binario, sin citas falsas ni pérdidas observadas. En los ocho pares del
nuevo binario hubo dos citas a 3 s y cuatro a 15 s. Las dos ganancias
proceden del enlace interno de contacto y de una página que tarda 3,25 s.
La misma página agotó el modo predeterminado en 2820 ms y el de 3 s en
2823 ms. El ampliado terminó en 3338 ms. No hubo fichas.

Dos controles solicitaron 20000 ms para poner a prueba el límite público.
La lectura única agotó el transporte en 8068 ms. La cadena de portada y
contacto agotó el plazo compartido en 14822 ms, incluyendo el proceso.
La segunda solicitud quedó sin evidencia. No se asignó un plazo nuevo
al salto interno.

Una tabla coincidió en dos valores y otra coincidió en ciudad pero discrepó
en año. Cada aviso apunta a las dos filas originales. Otra sede quedó
fuera. Ni el acuerdo ni la discrepancia generaron citas. El enlace
prohibido quedó sin GET. Con la faceta cubierta se omitió la segunda
lectura diferida y con una faceta ausente se mantuvo. Las pruebas ejercitan
solo HTTP. El seguimiento y el contraste se demostraron en simulación.
