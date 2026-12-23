# Verificación de la localidad en frases reales

La base (`99aba9e`) ya leía páginas que dicen dónde está el lugar, pero no
verificaba ninguna. En tres muestras reales de 20 lugares cada una, pasó de
**0 citas a 13 en 11 lugares** con 3 s, todas correctas al leerlas a mano. Hubo
0 citas en las 12 parejas con la ciudad equivocada. **Sigue siendo una
cobertura baja**: 11 de 60 lugares. No se encuentran más textos ni más
pasajes útiles, y la latencia total no mejora de forma medible.

## Antes y después

### Real: última muestra, no usada para ajustar

20 lugares y 4 parejas con la ciudad equivocada, [fijados antes de
consultar](fixtures/verification-sample.json). Binarios release alternados,
proceso y caché nuevos, dos documentos, tres facetas (`address` e `history`
pedidas, `locality` automática) y cuatro segundos entre consultas. Una sola
ejecución por celda: 96 consultas. Tiempo y memoria incluyen las 24 parejas.

| Medida | 3 s antes | 3 s después | 15 s antes | 15 s después |
|---|---:|---:|---:|---:|
| Textos leídos | 29 | 31 | 31 | 28 |
| Pasajes conservados | 57 | 58 | 58 | 55 |
| Pasajes útiles / lugares con alguno (valoración manual) | 38 / 16 | 38 / 16 | — | — |
| Citas correctas / lugares | 0 / 0 | 5 / 4 | 0 / 0 | 5 / 4 |
| Citas falsas | 0 | 0 | 0 | 0 |
| Citas con la ciudad equivocada | 0 | 0 | 0 | 0 |
| Fichas estructuradas | 0 | 0 | 0 | 0 |
| Mediana / máximo, ms | 1199 / 2852 | 1398 / 2410 | 1316 / 3572 | 1640 / 3462 |
| RSS mediana / máximo, MiB | 27,5 / 31,0 | 28,3 / 30,8 | 27,6 / 30,6 | 28,3 / 30,7 |

Los tiempos de red varían más que la diferencia entre versiones. No sirven
para atribuir una mejora ni un empeoramiento. Los catálogos de fichas estaban
desactivados, así que el cero de esa fila no los evalúa.

Las otras dos muestras también eran nuevas para la versión que las midió, y
se usaron después para ajustar la siguiente. Por eso solo la última valida el
resultado final.

| Muestra a 3 s | Versión | Citas antes | Citas después | Lugares | Falsas |
|---|---|---:|---:|---:|---:|
| Primera | intermedia | 0 | 4 | 3 de 20 | 0 |
| Segunda | intermedia | 0 | 4 | 4 de 20 | 0 |
| Tercera | final | 0 | 5 | 4 de 20 | 0 |

### Reconstruido: 14 lugares reales servidos en local

Páginas reales capturadas una vez y reproducidas en una red aislada. Son los
lugares usados para ajustar: miden repetibilidad y coste, no cobertura.
Release, 3 s, 56 ejecuciones por versión, alternadas y sin otras medidas a la
vez.

| Medida | Antes | Después |
|---|---:|---:|
| Textos por ronda | 24 | 24 |
| Pasajes conservados por ronda | 40 | 40 |
| Citas correctas / falsas por ronda | 0 / 0 | 12 / 0 |
| Lugares con cita | 0 de 14 | 9 de 14 |
| Mediana / p90 / máximo, ms | 358 / 1541 / 1787 | 380 / 1544 / 1811 |
| Extracción acumulada, ms | 7041 | 6538 |
| RSS mediana / máximo, MiB | 31,3 / 51,2 | 31,7 / 53,1 |

La extracción baja un 7 % por construir una sola vez el DOM visible. Son
unos milisegundos por página y **no se notan en el total**. La mediana sube
22 ms, pero emparejando por lugar el signo cambia: es la espera del servidor
simulado, que salta de unos 20 en 20 ms. La memoria sube un 1 %.

### Simulado: controles sintéticos

Los doce modos de `locality-replay.py` pasan con la versión final. Unas 60
frases engañosas quedan sin cita en las pruebas unitarias, y otra prueba
combina 5000 textos arbitrarios para comprobar que ninguno interrumpe el
proceso.

## Dónde se perdían los datos

En los 14 lugares reconstruidos: 162 candidatos, 27 seleccionados, 25 con
robots favorable, 24 textos, 40 pasajes y **0 citas**. La pérdida estaba en la
verificación, no en la búsqueda ni en el plazo. El tiempo es casi todo
espera: menos del 10 % es CPU.

## Qué cambia

- **Afirmaciones de ubicación.** El lugar pedido debe ser el sujeto. Vale un
  verbo de ubicación, una clasificación («es un museo de», «is a museum in») o
  «X in Ciudad has…». Se admiten calle, zona, región y país alrededor de la
  localidad, y se ignoran enlaces, énfasis y paréntesis.
- **Cita de una frase.** La faceta automática `locality` cita solo la frase que
  afirma la ubicación, sin arrastrar las vecinas.
- **Las facetas pedidas eligen primero.** La automática podía quedarse con el
  único pasaje de otra.
- **Párrafos minificados.** Se separan los bloques contiguos en documentos
  públicos. Antes se fundían en una frase.
- **Nombres genéricos.** En «Museo de Cádiz», la ciudad forma parte del nombre:
  «museo» a secas no identifica nada.
- **Tablas.** Una etiqueta repetida ya no se compara: no tiene un valor único.

No hay reglas por lugar, dominio ni caso ensayado. Robots, permisos, protección
SSRF y plazos (3 s por defecto, 15 s como máximo) no cambian.

## Probado y descartado

- **Reglas de ubicación más laxas.** Una versión previa aceptaba 26 frases
  engañosas, como «Getafe, Madrid» o «carretera a Madrid». Se reescribieron.
- **Dos análisis en paralelo.** Extracción un 11 % menor a cambio de un 10 % más
  de memoria, sin mejora total.
- **Guardar también el segundo mejor pasaje.** No añadió ninguna cita.
- **Quitar la espera de la segunda búsqueda.** Ahorraría hasta 1,5 s en algunas
  consultas, pero es el ritmo que se debe al índice. Se mantiene.
- **Reutilizar el cliente TLS.** Crearlo cuesta unos 3 ms.

## Lo que queda

- **Distritos.** «South Kensington, London» no se verifica: sin un nomenclátor
  no se distingue de «Getafe, Madrid», que sería falsa.
- **Frases sin sujeto o con otro nombre.** «Se encuentra en…» sin el nombre, o
  un alias que no coincide, quedan sin cita aunque el texto sea correcto.
- **Tablas.** Una fila de dirección no es prueba de localidad.
- **Homónimos.** Sin país en la petición no se distinguen dos ciudades con el
  mismo nombre. «En Málaga» puede significar la provincia.
- **Selección.** En la última muestra, 4 de 20 lugares no dieron ningún pasaje:
  desambiguaciones, robots, redirecciones o errores del sitio.
