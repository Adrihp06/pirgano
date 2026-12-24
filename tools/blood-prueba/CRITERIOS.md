# Criterios de la prueba de Blood (escritos el 24-12-2026, antes de medir)

## Qué se porta (fase 2)
La ruta real `pirgano fetch URL --selector CSS`: bytes → codificación → HTML5 → quitar lo oculto y
el ruido → selector → Markdown → limpieza → caché SQLite → CLI y MCP por stdio.
La ruta sin selector pasa por `rs-trafilatura` (unas 16.000 líneas de reglas, más un clasificador):
se cuenta como «hay que escribirla» y no se porta en la prueba.
Contenido principal: `main`, si no `article`, si no `body`.

## Con qué se compara
1. Fidelidad: contra el binario `pirgano` de esta rama, byte a byte.
2. Peso y rapidez: contra un programa en Rust que hace solo esta ruta, con las mismas
   bibliotecas que Pírgano, en dos compilaciones: tamaño (`z`, LTO completo) y velocidad (`3`, LTO completo).
   Las dos con `panic=abort`, y una más para la misma CPU que usa Blood (`x86-64-v3`).
Nunca contra el binario entero de 28 MB.

## Umbrales
| Tema | Se cumple si |
|---|---|
| Funciones | Ninguna imprescindible queda en «no es posible hoy» |
| Fidelidad en páginas reales | ≥ 99 % idénticas byte a byte, y ninguna pérdida de texto o celdas en el resto |
| Fidelidad en hostiles | Mismo resultado, o error limpio donde Rust también da error |
| Cierres inesperados | Cero (señal, trampa o corrupción) |
| Webs reales | Se conecta al menos a las mismas que Rust; cada fallo solo de Blood cuenta en contra |
| Más ligero | Programa ≥ 20 % menor que Rust-tamaño, o memoria máxima ≥ 20 % menor |
| Más eficiente | Mediana de tiempo ≥ 10 % menor que Rust-velocidad, en frío o en caliente, sin empeorar > 10 % la otra |
| Empate | Diferencias menores que la dispersión (P10–P90) no cuentan |
| Recorte en Rust | Se informa de cuánto baja cada paso y de qué se pierde |

## Cómo se mide
Intercalando programas, bajo `flock ~/.cache/pirgano-medicion.lock`, con carga media < 4 y como mucho
la mitad de los núcleos. Mínimo 20 repeticiones en frío y 30 en caliente (menos solo si una tarda > 2 s, y se dice).
Se dan mediana, P10 y P90. «Frío» es proceso nuevo con archivos ya en la memoria del sistema.

## Decisión
- Migrar: todo se cumple.
- Migrar una parte: fidelidad y cierres se cumplen, y esa parte gana en peso o rapidez sin perder funciones.
- Esperar: gana o empata en lo medido, pero hay funciones que hoy no existen o no son seguras.
- No hacerlo: no gana y además pierde funciones.
