# Pírgano · Herramientas de evaluación para Linux

Se pueden usar sin instalar Rust ni Python. Los ejemplos se ejecutan dentro de la
carpeta descomprimida. Sustituye las rutas por las de los ejecutables que quieras
comparar. La extensión social es opcional. Los ejemplos locales necesitan
permiso para abrir conexiones de bucle local. No necesitan acceso a Internet.

## Revisar un cambio

```bash
base=/ruta/pirgano-0.2.3-linux-x86_64
social=/ruta/pirgano-social-0.2.3-linux-x86_64/pirgano
out=$(mktemp -d)
./pirgano-eval check --bin "$base" --base-only --out "$out/base.json"
./pirgano-eval check --bin "$social" --social --out "$out/social.json"
```

El primer comando de evaluación exige que el binario base carezca del comando
`extract`. Comprueba 54 casos. El segundo exige la extensión y comprueba 71.
La referencia de 0.2.3 está integrada. La salida JSON indica `passed` y agrupa las
diferencias por familia. Se rechazan archivos de salida que ya existan. Un error
en mitad de una prueba puede terminar la ejecución antes de que haya un informe.

Para contrastar dos versiones con los mismos casos y cronometrar cada etapa,
usa dos compilaciones equivalentes. En la variante social añade `--social`.

```bash
old=/ruta/anterior/pirgano
new=/ruta/candidata/pirgano
./pirgano-eval bench "$old" "$new" --contracts --workflows --rounds 20 --out "$out/tiempos.json"
```

Se alterna el orden y se descarta una pareja de calentamiento. Las diferencias
funcionales hacen fallar el comando. Los límites opcionales de tiempo, tamaño,
CPU y memoria se detallan en [la guía](docs/pirgano-eval.md). Antes de fijarlos
mide la variación con el mismo ejecutable a ambos lados en una máquina libre.

## Medir solo la extracción social

Con dos binarios que incluyan `extract` puedes cronometrar cada caso por
separado e incluir una discusión sintética de 4.096 comentarios.

```bash
./pirgano-eval bench-extract "$old" "$new" --rounds 20 --jobs 1 --large --out "$out/serie.json"
./pirgano-eval bench-extract "$old" "$new" --rounds 20 --jobs 8 --large --out "$out/paralelo.json"
```

En Linux se registran tiempo, CPU y pico de memoria por proceso. El campo
`fixture_stats` sigue el orden de `fixtures`. Con `--max-fixture-slowdown-pct`
puedes limitar la ralentización de cada caso. Compara primero dos ejecuciones
del mismo binario para estimar la variación normal. Si se comparan dos
versiones nativas añade `--strict-stderr` para comprobar los diagnósticos de
los rechazos previstos.

## Documentos

```bash
./bench-documents --project-root "$PWD" verify --bin "$base"
./bench-documents --project-root "$PWD" boe-check --bin "$base"
```

Estos dos comandos usan las muestras incluidas del BOE y comprueban lecturas en
frío y en caliente, procedencia y los dos modos del lector de PDF.

## Búsqueda en vivo

`bench-search` incluye las consultas internas y la herramienta `mkqa` requiere
un conjunto de datos externo. La [guía del banco de búsqueda](docs/bench-search.md)
explica el origen de los datos, las opciones de espera y los criterios. Los ejemplos
de compilación y las rutas relativas de las guías se refieren al árbol de fuentes.
Aquí se pueden usar directamente `./bench-search` y `./mkqa`. El comando `agents`
sin `--report` envía consultas a proveedores externos. La presencia de un nombre o de
un fragmento candidato no demuestra que la respuesta sea correcta o esté vigente.
Guarda las capturas completas en un directorio privado.

Para medir lo que añade leer hasta dos páginas dentro de una sola llamada a
`web_search`, usa la [guía de una llamada](docs/bench-search.md#one-search-with-pages-included).
La primera orden abre conexiones. Las dos siguientes se ejecutan sin red.

```bash
./bench-search agents --bin "$base" --out "$out/una-llamada" --inline-pages 2 \
  --top-k 8 --fetch-tokens 4000 --seed 290 --interleave-langs --pause 3 --record-providers
./bench-search inline-review "$out/una-llamada"
./bench-replay "$out/una-llamada" --without wikipedia
```

El informe compara los fragmentos y el contenido de las páginas de la misma
respuesta. `inline-review` conserva la primera coincidencia contextual de cada
pregunta e idioma. Añade `--show-text` solo para preparar la revisión privada.
Si una búsqueda falló antes de registrar proveedores, su fila sigue contando
en el informe y la comparación de proveedores queda deshabilitada.

Para evaluar dos capturas de `agents` sin acceder a la red, usa
`./bench-search relevance anterior actual`. La
[guía de relevancia](docs/bench-search.md#blind-relevance-of-the-first-three-results)
explica cómo revisar a ciegas los tres primeros resultados de cada consulta.
El informe conserva las posiciones vacías en el denominador y separa los
recursos pertinentes de los que muestran una respuesta completa.

Para medir qué resultados aporta un proveedor, la primera orden recoge una
muestra pequeña en vivo. La segunda vuelve a ordenar los mismos lotes en
local, con y sin los de DuckDuckGo. Conserva los proveedores nativos en ambos
casos y deja Bing desactivado.

```bash
./bench-search agents --bin "$base" --smoke --fetches 0 --duckduckgo \
  --record-providers --out "$out/proveedores"
./bench-replay "$out/proveedores"
```

La [guía de repetición](docs/bench-search.md#replay-a-provider-comparison)
describe la comprobación de los resultados originales y cómo distinguir
una comparación sin datos de una que no cambia la clasificación.

Para comprobar una comparación guardada sin consultar proveedores, usa la
misma muestra, semilla, pausa y ficheros que en la recogida original.

```bash
./mkqa "$data/mkqa.jsonl" --seed 290 --skip-intents 40 --intents 100 --pause-ms 3000 \
  --verify "$data/run" --diagnostics
./bench-search places-quality --sample "$data/places.jsonl" --report --audit \
  --out "$data/new.jsonl" --compare "$data/old.jsonl"
```

El primer ejemplo requiere una captura hecha con `--keep-text` y muestra
los resultados por tramo y por orden de ejecución. El segundo requiere los
dos ficheros `.jsonl.meta.json` creados al completar las consultas. Compara
señales de nombre, localidad, identificador y web con sus propios denominadores.

### Revisar los fragmentos a ciegas

Para revisar la primera mención de cada entidad entre los tres primeros
resultados, genera un paquete privado y usa dos hojas de valoración
independientes. El formato se detalla en la
[guía de revisión](docs/bench-search.md#blind-review-of-two-saved-runs).

```bash
revision() {
  ./mkqa "$data/mkqa.jsonl" --seed 290 --skip-intents 40 --intents 100 \
    --pause-ms 3000 --verify "$data/run" --review "$@"
}
revision --show-text > "$out/privado.json"
revision --ratings "$data/a.json" --ratings "$data/b.json" > "$out/respaldo.json"
```

El paquete incluye las preguntas y los fragmentos sin identificar qué
ejecutable los devolvió. Mantén su contenido en privado. La salida de
`support_change` cuenta todas las búsquedas y agrupa las traducciones de
cada pregunta al estimar el intervalo de confianza.

### Medir una única llamada en las 200 consultas internas

```bash
./bench-search agents --bin "$base" --out "$out/una-llamada" --inline-pages 2 \
  --top-k 8 --fetch-tokens 4000 --seed 290 --interleave-langs \
  --timeout 15 --pause 3 --record-providers
./bench-search agents --report "$out/una-llamada"
```

El primer comando hace una llamada a `web_search` por consulta y puede leer
hasta dos páginas en esa llamada. El segundo trabaja sin red.
En `summary.json`, `inline_pages.all.page_only` cuenta las consultas
que solo encuentran un pasaje candidato en el cuerpo de una página.
`any_candidate` cuenta la unión de fragmentos y páginas de la misma
respuesta. El tiempo es el de la llamada completa. Los fallos cuentan
como cero. El directorio contiene consultas, URLs y texto en claro.

### Medir qué aportan las páginas en una sola búsqueda con MKQA

Usa `--read-top 2` con un único ejecutable. El banco evalúa primero los
ocho títulos y fragmentos de una respuesta y después incorpora hasta dos
páginas obtenidas en esa misma llamada. La
[guía de lectura](docs/bench-search.md#what-one-search-gains-by-reading-pages)
describe la recogida y sus límites. Para verificar una captura ya existente
sin enviar consultas nuevas, ejecuta el siguiente comando.

```bash
./mkqa "$data/mkqa.jsonl" --seed 290 --skip-intents 140 --intents 100 \
  --pause-ms 3000 --read-top 2 --verify "$data/pages"
```

`body_only` cuenta consultas en las que el nombre solo apareció al leer
una página. El denominador incluye consultas vacías y fallidas. El registro
privado de esta modalidad contiene texto de páginas.

Si se interrumpe una llamada, la [guía de recuperación](docs/bench-search.md#interruptions-during-a-single-call)
explica cuándo se puede usar `--resume-from` con `--skip-interrupted`.
Esta combinación omite la consulta pendiente, registra el hueco y continúa
con la siguiente. La posición omitida cuenta como un fallo de cobertura
y queda fuera de las mediciones de tiempo, páginas y errores de herramienta.

## Contenido

La carpeta incluye las herramientas de evaluación, la receta de Canarias y las
muestras públicas del BOE. Los binarios de Pírgano, los modelos, los audios, las
publicaciones privadas y las capturas de búsquedas quedan fuera del paquete. `sha256sum -c SHA256SUMS` comprueba la integridad de los archivos.
