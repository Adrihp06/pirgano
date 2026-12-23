# Optimización general, 23 de diciembre de 2026

Base: `99aba9e` (`feature/public-documents-228`). Queda fuera la extracción de documentos
públicos, que tiene su propio trabajo.

Las medidas locales alternan base y cambio en el mismo servidor (16 hilos, compartido con
otro agente, carga entre 2 y 5). Son medianas con el binario final. Dos tandas previas, de 9 y 12
pares, dieron lo mismo con diferencias de uno a dos puntos en tiempo. Los tiempos absolutos cambian algo entre
tandas por esa carga, así que solo se comparan números de la misma tanda.

## Antes y después

| Qué | Antes | Después | Cambio | Muestra | Tipo |
|---|---:|---:|---:|---|---|
| CI completa, con caché | 445 a 474 s | 135 a 152 s | −68 % | 2 ejecuciones antes, 3 después | real, GitHub Actions |
| Lista de herramientas de `pirgano mcp` | 18 742 bytes | 6 325 bytes | −66 % | exacto | real |
| Leer 3 páginas en una llamada | 189 ms | 90 ms | −52 % | 8 pares | páginas reales, servidor local |
| Leer 5 páginas en una llamada | 358 ms | 127 ms | −65 % | 8 pares | páginas reales, servidor local |
| Leer 15 páginas, una a una (suma) | 1 608 ms | 1 177 ms | −27 % | 5 pares | páginas reales, servidor local |
| Memoria máxima, una a una | 75 MB | 67 MB | −11 % | 5 pares | igual |
| Memoria máxima, varias a la vez | 48 MB | 61 MB | **+29 %** | 8 pares | igual |
| Releer un PDF guardado en caché pidiendo enlaces | 34 ms | 0,3 ms | −99 % | 7 pares, 5 PDF | PDF reales, servidor local |
| Resultados repetidos por http/https/www | 3 de 180 | 0 de 180 | | 18 búsquedas grabadas | respuestas reales, repetidas sin red |
| Binario | 28,75 MB | 29,17 MB | **+1,5 %** | exacto | real |

La lectura de páginas da la misma salida en las 15 páginas (se compara un resumen
criptográfico del JSON entero, salvo la latencia). La evaluación congelada del proyecto da 54 casos de 54 sin
cambios y el mismo DCG@10 (4,661).

La memoria sube al leer varias páginas a la vez porque ahora se procesan de verdad en
paralelo. El binario crece por compilar siete dependencias para velocidad.

## Qué se ha cambiado

1. **CI.** El trabajo `test` se reparte en tres que corren a la vez. Se quita la información
   de depuración (cada ejecutable de prueba pesaba unos 535 MB y ahora 147 MB), se guardan en
   caché los subproyectos que se compilaban de cero y los paquetes de apt. Una ejecución de
   hoy estuvo 63 minutos parada en `apt-get`. Las 644 líneas de resultado de pruebas de antes
   siguen todas, más las nuevas. Un push nuevo cancela la ejecución anterior del mismo PR.
2. **Contexto del agente.** El esquema de salida de `web_documents` ocupaba dos tercios de la
   lista de herramientas por defecto. Ya no se publica ahí. Las respuestas no cambian y
   `--full` lo mantiene. El ahorro en tokens depende del cliente: algunos no pasan ese esquema
   al modelo.
3. **Lectura de páginas.** Cada página se analizaba hasta cuatro veces antes de pasar al
   extractor y ahora una. Además, la
   extracción ya no bloquea la tarea de la petición, así que varias páginas avanzan a la vez.
4. **Compilación.** Siete dependencias de análisis de HTML y expresiones regulares se compilan
   para velocidad en vez de tamaño (−13 % de tiempo por página).
5. **Caché.** Un PDF, un README o un texto ya guardados se volvían a descargar y procesar cada
   vez que se pedían enlaces, que es lo que hace `research`. Corregido.
6. **Disco.** La caché no borraba nunca lo caducado. En la instalación de este servidor las 628
   entradas estaban caducadas. Ahora se limpia una vez al día. Las páginas se conservan 30 días más
   porque su ETag aún puede ahorrar una descarga.
7. **Búsqueda.** Una misma página con http, https o www ocupaba varios huecos. Ahora es un solo
   resultado, con preferencia por https, y los filtros de dominio se aplican antes de unir.

## Zonas que ya estaban bien

- **Arranque.** `--version` 4 a 5 ms, saludo MCP 5,5 ms, motor listo 22 ms, 21 MB de memoria. Sin cambios.
- **Acierto de caché de páginas.** 1,3 a 1,7 ms.
- **Fusión y orden.** 30 búsquedas grabadas en unos 33 ms, con el arranque del proceso incluido.
- **Monitorización.** Solo compara los campos de la receta y reutiliza los PDF ya leídos. Se
  mide dentro de los flujos congelados (153 ms frente a 158 ms, dentro del ruido).
- **Fallos parciales.** Los proveedores caídos se avisan y no bloquean más allá de su límite.
- **Contenido social.** Solo se ha medido con la prueba sin red de la CI. Sin cambios.

## Probado y descartado

- **Compartir o ajustar el DNS.** Cinco configuraciones, cuatro rondas de 18 dominios. Con un DNS
  sano no hay diferencia y con el de este servidor ninguna lo arregla.
- **Compilar todo para velocidad.** Entre un 17 y un 21 % menos en una prueba aislada de
  extracción, frente al 13 % de la selección. Engorda todo el programa, y el resto espera a la red.
- **Quitar los esquemas de salida de `--full`.** Ahorraría unos 32 KB, pero cambia un contrato
  que la evaluación congela.
- **Detectar el idioma solo con el principio de la página.** Costaría hasta un 8 % del tiempo,
  pero la mayoría de páginas ya declara su idioma y no se ejecuta.

## No medido

- **OCR y voz con modelos reales.** No hay modelos PP-OCRv6 en este servidor y no se han
  descargado. La CI prueba el flujo con programas simulados.
- **Latencia real de búsqueda, antes frente a después.** Los cambios no la tocan. En 8
  búsquedas reales con DNS sano se movió entre 0,3 y 1,8 s en ambas versiones.

## Lo que queda, por orden de valor

1. **DNS de este servidor (fuera del código).** Dos de los tres servidores de
   `/etc/resolv.conf` no contestan y el tercero parece perder consultas en ráfaga. Cada conexión de
   `curl` tarda 8 s y Pírgano pierde proveedores. Afecta a todo lo que corre aquí. Coste bajo.
2. **Espera a proveedores lentos.** Lemmy, GDELT, Crossref y Archive.org agotaron 1,8 s en alguna
   búsqueda sin aportar nada. Cortar antes ahorraría hasta 1 s, pero exige medir la calidad con
   más búsquedas valoradas. Hoy el agente puede usar `time_budget_ms`.
3. **`rs-trafilatura`.** Es más del 85 % del tiempo que queda por página. Mejorarlo exige cambiar
   la dependencia. Riesgo medio.
4. **PDF generales.** 27 a 51 ms por boletín, casi todo en `pdf-extract`. Sin cambios aquí.
5. **Esquemas de `--full`.** 58 KB por conversación. Conviene decidirlo con un cambio de versión.
6. **OCR.** Medir con modelos reales antes de tocar nada.
