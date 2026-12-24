# Pírgano en Blood: prueba para decidir

> **Sin revisar por otra persona o agente.** Las cifras son del autor de la prueba. Los datos y las páginas medidas no se publican.

24-12-2026. Pírgano `origin/main` 9f96837 (0.2.3) frente a Blood 0.0.22. Código: rama local `Adrihp06/prueba-blood`, carpeta `tools/blood-prueba/`. Datos: `blood-prueba-datos.tsv`.

## Recomendación: no migrar ahora, y buscar la mejora en Rust

Según las reglas escritas antes de medir, el resultado es **esperar**: Blood iguala el resultado y mejora tiempo y memoria frente a las bibliotecas actuales, pero hoy se perderían funciones imprescindibles.

Una comprobación añadida después cambia lo que hay que esperar. Traduje el mismo lector de Blood a Rust, función por función, y **Rust con ese diseño empata en tiempo y gasta algo menos de memoria**. La mejora viene de haber reescrito el lector, no del lenguaje.

| Lector completo (misma ruta) | Rust con las bibliotecas de Pírgano | Blood | Rust con el diseño de Blood |
|---|---|---|---|
| Página mediana (97 KB), en caliente | 3,91 ms | 1,30 ms | **0,99 ms** |
| Página grande (895 KB), en caliente | 68,4 ms | 15,9 ms | **15,2 ms** |
| Memoria máxima, página de 2,3 MB | 49,8 MB | 25,8 MB | **24,4 MB** |
| Memoria, 8 lecturas a la vez | 300 MB | 179 MB | **118 MB** |
| Programa más pequeño | 7,16 MB | 7,43 MB | **6,29 MB** |
| Mismo Markdown que `pirgano` | sí | sí | sí |

- **¿Más ligero?** En memoria sí (hasta la mitad en páginas grandes, casi igual en las pequeñas), en tamaño no: el programa en Blood pesa un 4 % más que el de Rust compilado para tamaño.
- **¿Más eficiente?** Entre 3 y 4 veces más rápido en caliente que las bibliotecas actuales y entre 1,8 y 3,5 en frío, pero lo mismo se consigue en Rust.
- **¿Conserva todo?** No. Es la condición que no se cumple.

| Criterio escrito antes de medir | Resultado |
|---|---|
| Ninguna función imprescindible imposible hoy | **No se cumple** |
| ≥ 99 % de páginas reales idénticas | Se cumple: 100 % |
| Ningún cierre inesperado | Se cumple en las pruebas del lector |
| Conectar con las mismas webs que Rust | **No se cumple**: 85 frente a 89 |
| Programa o memoria ≥ 20 % menor | Se cumple por la memoria en páginas grandes; no por el tamaño |
| ≥ 10 % más rápido sin empeorar lo demás | Se cumple al leer; **no** al responder desde la caché |

### Qué se perdería hoy

1. **Las webs que solo hablan TLS 1.2**: 4 de las 89 probadas (alpen-route.com, schilthorn.ch, kyohaku.go.jp y pompeiisites.org).
2. **Imitar a un navegador**, que usan DuckDuckGo, Bing, Seznam y RightDAO.
3. **Leer PDF**: el paquete de Blood leyó 0 de 21 PDF reales; `pdf-extract`, los 21.
4. **macOS con Intel**: ni un «hola» compila para esa plataforma desde aquí. Windows es experimental.
5. **Que una página mala no tumbe el servicio**: en Blood, un índice fuera de rango termina el proceso entero y no se puede capturar. Pírgano hoy sí lo aísla en `serve` y `mcp`.
6. **Seguridad de la conexión**: su propio SECURITY.md dice que el TLS y la criptografía no están auditados y que el control de propiedad acepta algunos programas inseguros.

Los tres primeros puntos quizá se podrían suplir enlazando bibliotecas C, porque Blood sabe llamarlas (lo probé con ONNX Runtime). No lo probé para TLS ni PDF, y añadiría peso y dependencias.

Además habría que escribir de nuevo casi todo lo demás: unas 48.000 líneas de buscadores y redes sociales, y `rs-trafilatura` (unas 16.000 líneas y un clasificador entrenado), que es la vía que `fetch` usa por defecto y que esta prueba no cubre.

### Qué tendría que cambiar en Blood para revisarlo

- TLS 1.2 (o un enlace mantenido a BoringSSL, que daría también la huella de navegador) y una auditoría externa.
- Texto de PDF con fuentes incrustadas, Type0 y ToUnicode.
- Poder aislar un fallo dentro del proceso.
- macOS Intel, y Windows y macOS ARM probados en su CI.
- Una versión con compatibilidad garantizada. El repositorio se creó el 12-12-2026 y sacó tres versiones en unas 14 horas.

Lo miraría otra vez cuando salga la 1.0, o antes si aparecen los tres primeros puntos.

### Qué haría en su lugar

1. **Recortar Pírgano sin cambiar de lenguaje.** Con LTO completo, el binario baja de 32,8 a 28,9 MB (−12 %) sin quitar ninguna función. Pasando además todo a `z` llega a 26,7 MB (−18 %), a cambio de leer más despacio. Bajar más exige quitar funciones.
2. **Valorar el lector nuevo en Rust** para la ruta con selector. Son unas 4.000 líneas que habría que mantener en lugar de bibliotecas conocidas, así que solo compensa si leer páginas grandes o muchas a la vez es hoy un problema. No sé cuánto ganaría la ruta por defecto: no la medí.

## Cuánto pesa Pírgano si solo se recorta

| Compilación del binario entero | Tamaño | Frente a hoy | Qué se pierde |
|---|---|---|---|
| Como hoy | 32,8 MB | — | — |
| LTO completo | 28,9 MB | −12 % | Nada; compila más lento |
| LTO completo y `z` por defecto | 27,5 MB | −16 % | Algo de rapidez, salvo en las bibliotecas que ya van para velocidad |
| Lo mismo, y también esas bibliotecas a `z` | 26,7 MB | −18 % | Rapidez al leer páginas |
| `z` sin `impersonate` | 24,2 MB | −26 % | Los buscadores que piden imitar a un navegador |
| `z` sin funciones opcionales | 23,2 MB | −29 % | Lo anterior, los buscadores web y `scrape` |
| Todo a `z`, sin funciones opcionales | 22,4 MB | −32 % | Todo lo anterior |
| Con `full` (modelos locales) | 35,2 MB | +7 % | Nada; es la versión completa |

La versión actual pesa 32,8 MB, no 28: la versión anterior que medí (d89f975) pesaba 27,9 MB. Entre otras cosas, desde entonces ya no usa `panic=abort`, compila varias bibliotecas para velocidad y verifica documentos públicos. No medí cuánto más lento va Pírgano entero con `z`. En la parte aislada, pasar todo a `z` hizo la lectura entre 1,5 y 1,65 veces más lenta que con el perfil actual, así que no lo aplicaría sin medirlo.

## Fase 2: la parte real

Lee un archivo o una URL, detecta la codificación, interpreta el HTML, quita lo oculto, aplica el selector, da el Markdown, usa la caché de Pírgano y lo ofrece por MCP. Es la ruta de `pirgano fetch --selector`. En Blood son 4.662 líneas más dos archivos de tablas generadas.

### Fidelidad

| Prueba | Blood igual a la referencia |
|---|---|
| 126 páginas reales × 3 selectores, frente al código real de Pírgano | 378 de 378, byte a byte (en 161 el selector no existe en la página) |
| Las mismas más 1.768 casos de html5lib y 6.000 páginas rotas al azar, frente a la parte en Rust | 7.894 de 7.894 |
| 5.000 tablas al azar × 2 selectores (celdas unidas, anidadas, mal cerradas) | todas |
| 22 codificaciones, más páginas sin declararla | todas |
| Lectura por MCP de las 126 páginas | mismos datos |
| Cierres inesperados en esas pruebas | 0 |

La traducción a Rust también coincide en las 7.894 entradas, las 5.000 tablas (con un selector), las codificaciones y la lectura por MCP. No le pasé las páginas hostiles.

### Tiempo y memoria

Mediana [P10–P90], con 30 a 50 repeticiones; en las filas de varias lecturas a la vez son 4 repeticiones y [mínimo–máximo]. Las bibliotecas actuales aparecen compiladas para velocidad, la opción más rápida que tienen.

| | Rust actual | Blood `--opt 3` | Rust, diseño de Blood |
|---|---|---|---|
| En frío, 24 KB (ms) | 4,37 [4,01–5,14] | 2,48 [2,15–2,82] | 3,05 [2,39–3,44] |
| En frío, 97 KB (ms) | 7,92 [7,42–8,69] | 3,72 [3,16–4,41] | 3,99 [3,72–4,61] |
| En frío, 895 KB (ms) | 81,1 [73,6–182] | 24,8 [20,7–46,7] | 23,4 [19,7–38,5] |
| En frío, 2,3 MB (ms) | 202 [194–249] | 58,3 [56,3–60,3] | 56,7 [54,6–61,8] |
| En caliente, 24 KB (ms) | 1,10 [1,07–1,28] | 0,35 [0,34–0,38] | 0,28 [0,27–0,29] |
| En caliente, 97 KB (ms) | 3,91 [3,74–4,24] | 1,30 [1,22–1,51] | 0,99 [0,98–1,03] |
| En caliente, 895 KB (ms) | 68,4 [63,0–76,4] | 15,9 [14,9–24,3] | 15,2 [14,5–16,2] |
| En caliente, 2,3 MB (ms) | 156 [150–185] | 40,6 [39,9–44,0] | 58,9 [44,9–84,7] |
| Respuesta desde la caché, proceso nuevo (ms) | 2,26 [2,08–2,47] | 7,45 [7,14–8,10] | 2,08 [1,85–2,65] |
| Memoria máxima, 24 KB (MB) | 7,12 [6,98–7,22] | 6,86 [6,66–6,95] | 5,85 [5,76–6,00] |
| Memoria máxima, 97 KB (MB) | 8,34 [8,17–8,50] | 7,18 [7,00–7,37] | 6,30 [6,14–6,39] |
| Memoria máxima, 2,3 MB (MB) | 49,8 [49,6–49,9] | 25,8 [25,7–26,0] | 24,4 [24,3–24,5] |
| Memoria desde la caché (MB) | 6,19 [6,01–6,39] | 10,1 [10,0–10,3] | 5,89 [5,76–6,12] |
| Páginas por segundo, de una en una | 59,3 [59,1–63,5] | 208 [187–234] | 205 [156–227] |
| Páginas por segundo, 4 a la vez | 194 [150–236] | 608 [472–755] | 566 [469–803] |
| Páginas por segundo, 8 a la vez | 301 [223–323] | 1025 [726–1101] | 1000 [776–1117] |
| Memoria, 8 a la vez (MB) | 300 [281–305] | 179 [174–183] | 118 [115–120] |

- **Punto débil de Blood:** responder desde la caché en un proceso nuevo tarda 7,5 ms frente a 2,3, y gasta más memoria. Es más de lo que tarda en leer desde cero una página mediana (3,7 ms).
- **Servidor MCP** tras leer las 126 páginas tres veces: Rust actual 53 MB, Blood 32 MB, Rust con el diseño nuevo 13 MB (máximo 29).
- **Páginas hostiles** (35 formas, 2 GB y 20 s de límite): ningún cierre inesperado. Agotan el tiempo 7 en Rust y 2 en Blood (`div-200000` y `blockquote-20000`, que también fallan en Rust). En las demás, la salida es idéntica.

### Tamaño y compilación

| Programa (misma parte) | Tamaño |
|---|---|
| Rust, para tamaño | 7,16 MB |
| Rust, perfil de Pírgano | 8,39 MB |
| Rust, para velocidad | 10,82 MB |
| Blood `--opt z` | 7,43 MB |
| Blood `--opt 3` | 8,85 MB |
| Blood `--opt 3` para cualquier procesador x64 | 9,28 MB |
| Rust con el diseño de Blood, para tamaño | 6,29 MB |
| Rust con el diseño de Blood, para velocidad | 9,71 MB |

La mayor parte del peso de Blood es su SQLite: un programa que solo abre la caché ya ocupa 5,7 MB.

| Compilar (mediana [mínimo–máximo]) | Rust | Blood |
|---|---|---|
| Desde cero, optimizado | 131 s [92,7–168] | 81,8 s [34,7–88,4] |
| Tras un cambio de código, optimizado | 61,3 s [35,9–66,9] | 6,81 s [5,33–10,9] |
| Desde cero, desarrollo | 32,3 s [31,4–66,4] | 22,8 s [18,8–38,1] |
| Tras un cambio de código, desarrollo | 1,03 s [0,74–1,65] | 2,19 s [2,08–4,69] |

Blood recompila mucho antes la versión optimizada tras un cambio; en desarrollo, Rust es más rápido. Son 3 vueltas desde cero y 5 con cambios, con la máquina muy cargada (de 7 a 27), así que solo valen las diferencias grandes. En Rust, «desde cero» incluye todas las bibliotecas externas.

## Fase 1: qué hay en Blood para cada función

«Probado» quiere decir que hay un programa en `tools/blood-prueba/`. Lo demás sale de leer los paquetes de Blood 0.0.22, sin ejecutarlos.

| Función de Pírgano | En Blood hoy | Cómo lo sé |
|---|---|---|
| **Red** | | |
| HTTP/1.1 y TLS 1.3 | Existe | Probado: 85 de 89 webs. En 2 de ellas hay que permitir la redirección a http, que rechaza por defecto |
| Webs que solo hablan TLS 1.2 | **No es posible hoy** con sus paquetes | Probado: 4 de 89 fallan. Haría falta escribir TLS 1.2 o enlazar una biblioteca C |
| HTTP/2 | Existe, por una interfaz de bajo nivel aparte del cliente normal | Probado: 69 de las 70 webs que lo ofrecen |
| Descomprimir gzip y brotli | Existe, a mano: el cliente entrega el cuerpo comprimido | Probado |
| Imitar a un navegador (wreq: DuckDuckGo, Bing, Seznam, RightDAO) | **No es posible hoy** con sus paquetes | El paquete `tls` no permite fijar la huella de Chrome. Habría que enlazar BoringSSL |
| IPv6 | Hay que escribirlo | El cliente HTTP solo marca direcciones IPv4 |
| Revocación de certificados (OCSP, CRL) | No existe | Documentación de `tls` |
| Protección contra direcciones internas, ritmo por web, robots.txt | Hay que escribirlo | Existe `ratelimit`; el cliente ya rechaza IP privadas por defecto |
| **Lectura de páginas** | | |
| HTML5 tolerante | Hay que escribirlo: no hay paquete | Probado: escrito, unas 2.300 líneas, igual que html5ever en 7.894 entradas |
| Codificaciones que no son UTF-8 | Hay que escribirlo: solo trae UTF-8 y windows-1252 | Probado: escrito, 22 codificaciones iguales |
| HTML a Markdown y selectores CSS | Hay que escribirlo | Probado. De los selectores, solo etiqueta, clase, id, atributo e hijos |
| Extracción sin selector (rs-trafilatura, con clasificador entrenado) | Hay que escribirlo: unas 16.000 líneas | No probado. Es la vía que Pírgano usa por defecto |
| PDF | **No es posible hoy** con su paquete | Probado: lee 0 de 21 PDF reales; pdf-extract, 21 de 21 |
| Verificación de documentos públicos (`document*.rs`, unas 7.600 líneas) | Hay que escribirlo | Sin probar |
| Office, ZIP, feeds, XML | Existen `zip` y `xml`; encima hay que escribirlo todo | Sin probar |
| Que un fallo en una página no tumbe el servicio | **No es posible hoy** dentro del mismo proceso | Probado: un índice fuera de rango termina todo con código 101, aunque haya `try`. Habría que leer cada página en un proceso hijo |
| Proceso hijo con límite de memoria y tiempo | Existe, llamando a C para el límite de memoria | Probado |
| **Datos** | | |
| Caché SQLite actual | Existe (`bsqlite`) | Probado con una copia de la caché real. Necesita reintentos: con varios procesos devolvía «ocupada» |
| JSON, TOML, expresiones regulares, fechas, SHA-256 | Existe | JSON y expresiones, probados |
| Esquemas de las herramientas (schemars) | Hay que escribirlo | |
| **Modelos** | | |
| ONNX Runtime (ort) | Existe a través de C | Probado con un modelo mínimo |
| tokenizers y model2vec | Hay que escribirlo: son bibliotecas de Rust sin interfaz C | Sin probar |
| OCR | Hay que escribirlo sobre ONNX y el paquete `image` | Sin probar |
| Voz a texto (tinyasr) y subtítulos | Hay que escribirlo o seguir con el programa actual como proceso hijo | Sin probar |
| **Interfaces** | | |
| Órdenes de terminal: search, fetch, research, images, map, places-batch, scrape, watch, extract, capabilities, engines, doctor, setup, config, install, uninstall, replay | Hay que escribirlas; existe el lector de argumentos | |
| MCP por stdio | Hay que escribirlo | Probado: `web_fetch` funciona; son 66 líneas |
| MCP por HTTP, `serve` (REST, SSE), `/metrics` | Hay que escribirlo sobre `http` y `metrics` | Sin probar. Blood pide poner otro programa delante para el TLS |
| Control de Chromium | Existe lo necesario | Probado: abre, ejecuta JavaScript y lee el texto |
| Unos 45 buscadores y fuentes, redes sociales, perfiles | Hay que escribirlo: unas 48.000 líneas | |
| **Plataformas que publica la CI** | | |
| Linux x64 y arm64 | Existe. En x64 pide un procesador de 2013 o posterior, salvo con `BLOOD_CPU=generic`, y glibc 2.34; Pírgano promete 2.28 | Probado en x64 |
| macOS Apple Silicon | Existe, desde macOS 15 | No probado: falta el SDK |
| macOS Intel | **No funciona hoy** | Probado: ni un «hola» compila para `macos-x64` desde Linux, la única vía que documentan |
| Windows x64 | Experimental, según su documentación | No probado |

## Límites de esta prueba

- **Máquina compartida.** La medición del informe empezó con carga 3,85, dentro del criterio (menos de 4), pero acabó con 9,4 en 16 núcleos, en parte por la propia prueba. Los programas se turnaban en orden aleatorio, así que la comparación es justa; los milisegundos absolutos pueden ser algo altos.
- **Un cambio frente a los criterios:** decían `panic=abort` para la parte en Rust. El Pírgano actual lo prohíbe, y lo quité.
- **La traducción a Rust no estaba en los criterios.** La añadí para separar lenguaje y diseño.
- **La ruta por defecto** (sin selector) no está portada ni medida en Blood.
- **Sin probar:** tokenizers, model2vec, OCR, voz a texto, MCP por HTTP, `serve` y Office. macOS ARM y Windows fallaron al enlazar por falta de SDK aquí, así que no concluyen nada.
- **Red:** se midió si conecta, no la velocidad.
- **Repetición.** Otra medición completa con más carga (9,6 al empezar) está en los datos como `medicion-2`. Da las mismas conclusiones frente a las bibliotecas actuales. Entre Blood y su traducción a Rust el ganador cambia según la página, por eso lo cuento como empate.

## Cómo repetirlo

Todo está en `tools/blood-prueba/`, y los criterios, en `CRITERIOS.md` (commit e527a6e, anterior a las medidas).

1. **Instalar sin root** en `~/.cache/pirgano-blood/`: `scripts/montaje/get-llvm.sh` (LLVM 23.1.8, comprueba la suma) y `blood-0.0.22-linux-x86_64.tar.gz` de la página de versiones, SHA-256 `f2189452575967f00d754e8a9c67dc6a915f9d8e8110b65514dcf52547e20b7b`, en la subcarpeta `blood/`. `env.sh` prepara el entorno.
2. **Páginas:** `scripts/descarga.py` (respeta robots.txt). Las webs cambian: las 126 usadas y los programas medidos están en `blood-prueba-material.tar.zst`, junto a este informe.
3. **Compilar:** `scripts/montaje/variants.sh` (todas las variantes de la parte), `recorte.sh` y `recorte-extra.sh` (Pírgano recortado), `clean-builds.sh` y `edit-builds.sh` (tiempos).
4. **Fidelidad:** `scripts/fidelity.sh PÁGINAS SALIDA ORÁCULO RUST BLOOD`; `mutate.py` con 6000 y semilla 1; `tables.py` con 5000 y semilla 7; `compare_many.py`, `encodings.py` y `mcp_all.py`.
5. **Medir:** `gcc -O2 -static scripts/launch.c -o launch` y `scripts/montaje/wait-measure.sh N`, que espera el turno de medición.
6. **Fase 1:** un programa por duda en `fase1/` (red, h2, db, pdf, hijo, onnx, cromo, fallo). `onnx` necesita en `inc/` las cabeceras de ONNX Runtime 1.32.0, y `cromo`, un Chromium instalado. Los 21 PDF reales eran archivos de esta máquina y no se han copiado; sus nombres están en los datos.
