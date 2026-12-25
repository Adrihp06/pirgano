# Borradores de lugares con fuentes comprobables

Este ejemplo experimental para Linux usa Pírgano para localizar páginas y un modelo de texto para preparar borradores privados en inglés y español. No publica nada. Revisa los resultados antes de usarlos.

## Antes de empezar

Necesitas Python 3.11 o posterior, Bash, Pírgano con `places-batch --sources` y un cliente compatible con la interfaz JSON de Pi. El cliente debe aceptar `--thinking`, `--system-prompt` y las opciones de aislamiento de `modelo.py`. Cada llamada se hace sin herramientas, extensiones, MCP, habilidades, plantillas, contexto, temas ni sesión, porque el texto de las páginas no es de fiar. La página entra por la entrada estándar, que se cierra al terminar. Configura las credenciales mediante el cliente.

La búsqueda consulta servicios externos: Wikidata, Wikipedia y Overpass y, si activas el respaldo, el modelo de terreno de Open-Meteo y las webs que citan los artículos. El proveedor del modelo recibe datos del lugar y texto de las páginas. Utiliza únicamente datos que puedas compartir y revisa los límites, costes y condiciones de cada servicio. Configura el agente de usuario y el servidor Overpass en una copia de `ejemplo.toml`.

## Ejecución

Desde esta carpeta, indica el identificador de modelo que admite tu cliente y una ruta de salida privada fuera del repositorio.

```bash
export FICHAS_MODELO=proveedor/modelo
export FICHAS_PI=pi
export FICHAS_SIMULTANEAS=2 FICHAS_POR_MINUTO=15
./fichas.sh catalogo.jsonl "$HOME/.cache/borradores" 1 ejemplo.toml
```

El catálogo es JSONL con un objeto por línea. Ejemplo ficticio

```json
{"id":"a","nombre":"Museo de ejemplo","tipo":"museum","pais":"ES","lat":"0","lon":"0"}
```

Los campos opcionales son `alias`, `web_catalogo`, `localidad`, `wikidata` y `osm`. El número indica cuántas filas tomar desde el principio. Los identificadores deben ser únicos y contener solo letras ASCII, dígitos, guiones y guiones bajos. Se conservan las entradas sin web y los resultados vacíos. Repetir el comando permite reanudar, también otro día. La fecha del lote es la de sus fuentes y queda en `dia`. Usa otro directorio al cambiar de configuración o modelo, o para buscar fuentes nuevas.

El código de salida es 0 si el lote está completo y 75 si el resultado sirve pero falta alguna respuesta del modelo. En ese caso los demás lugares están terminados y basta repetir el comando. Cualquier otro código indica un fallo que detuvo el proceso.

Una duda razonada no cambia al repetir. Para volver a preguntar por esos lugares, sin buscar de nuevo, añade `--reintentar` como primer argumento. Solo se levanta con dos respuestas favorables seguidas. Las anteriores se guardan en `auditoria/`.

## Comprobaciones y resultados

1. Pírgano identifica el lugar y busca fuentes. Se apartan las identidades dudosas. Cuando hay identidad se leen los artículos de Wikipedia: primero el de la lengua de la zona, también la regional, después el inglés y otro si hace falta. La lengua sale de Wikidata. Entre dos lecturas pasan 6,5 segundos, porque Wikipedia bloquea las ráfagas. Se puede cambiar con `FICHAS_RITMO_WIKI`.
2. El modelo filtra cada página, incluso las pendientes de confirmar. Extrae hechos y datos prácticos con citas. Los guiones comprueban cifras y texto y el modelo revisa el contexto con todas las páginas del lugar delante. Si dos páginas se contradicen no se elige ninguna: los datos salen del borrador y quedan en `discrepancias`. Si el choque solo toca un detalle, sale ese detalle.
3. La auditoría recibe el texto y todas las páginas aceptadas del lugar. Las frases van en una llamada y los avisos en otras, de cinco en cinco, porque con mucho que decidir el modelo se agota razonando. `FICHAS_AUDITORIA` cambia su nivel de razonamiento, que es `low`. El modelo dice qué es el sujeto, con las palabras literales en que se apoya, y si cada actividad mencionada sigue vigente, ha cesado o no consta, con la cita de apoyo y la de cualquier cierre. El código comprueba que las citas existen, que la página nombra el lugar y que un uso actual procede de una página propia leída con el lote. Lo que no se comprueba queda en duda. También busca frases del borrador que se contradicen y hechos graves que faltan, como un cierre o un derribo previsto. Si el tipo del catálogo no encaja pero el nombre y el punto coinciden, el lugar sigue adelante con un `aviso_tipo`. Otro lugar con el mismo nombre queda fuera.
   - **Datos que solo da Wikipedia (opcional, apagado).** Con `FICHAS_RESPALDO=1`, medidas, altitudes, calles, fechas, cifras, peligros, cierres y otros estados de hoy necesitan otra fuente, y todas las ediciones de Wikipedia cuentan como una. `respaldo.py` la busca en este orden: las páginas propias ya leídas, la web del catálogo, hasta seis páginas que cita el propio artículo, los datos con referencia de Wikidata, el terreno y OpenStreetMap. Las calles, las alturas y las longitudes las compara el código. Una web que copia el artículo no sirve. Lo que no se confirma se quita de la frase, no del lugar, y queda en `sin_respaldo` con su motivo. Evita datos falsos, pero también quita muchos correctos, y no se ha medido en la ruta completa. Usa otro directorio de salida al cambiar la opción.
   - **Cierres y temporadas.** Llevan sus fechas y su año, o dicen que la página no los da. Un cierre que no se ha podido confirmar no se afirma: el borrador pide comprobar antes de ir y el caso queda en `cierres_por_confirmar`.
   - **Textos con arreglo.** Si a un aviso le falta una condición que está en la página, o un texto está mal traducido o en otro idioma, se corrige con su cita, hasta dos veces, y pasa por otra lectura. Solo se retira si no tiene arreglo.
   - **Identidad.** Otra localidad deja el lugar en duda, igual que un alias sin segundo apoyo, un encabezado suelto o un municipio en vez del monumento.
4. La redacción recibe únicamente hechos seleccionados. Se revisan las frases, la traducción y las condiciones prácticas contra las páginas. La última comprobación copia el tramo literal de la página guardada o descarta el dato.
5. Consulta **salida.jsonl** para el resultado en orden. **borradores.jsonl** conserva el estado, la fecha, las fuentes, los fragmentos y las exclusiones de la etapa anterior. Los archivos de `lugares/` y `registro.jsonl` son intermedios. Las páginas en `paginas/` permiten revisar la evidencia. No las redistribuyas. Los registros de uso son `llamadas.jsonl` y `audit-llamadas.jsonl`. Una respuesta que se alarga razonando sin contestar se corta. Se pide otra vez con menos cosas, o sin razonamiento si ya no se puede dividir. El límite, en caracteres, es `FICHAS_TOPE`.

La literalidad de una cita no garantiza que la interpretación sea correcta. Las revisiones automáticas pueden repetir el mismo error.

## Pruebas sin red ni modelo

```bash
python3 test_verifica.py
FICHAS_MODELO=ninguno python3 -m unittest discover
```

## Medir la auditoría

`casos/` contiene lugares inventados en 14 idiomas, con parejas correctas y falsas. Ajusta las instrucciones solo con `desarrollo.jsonl` y reserva para el final los casos que no hayas mirado. `apartados.jsonl` ya se usó y cuenta como desarrollo. `apartados-2.jsonl` se selló después y también se ha usado ya. `apartados-3.jsonl` solo se ha pasado con el método anterior y `apartados-4.jsonl` con ninguno: quedan para la próxima medida. `desarrollo-3.jsonl` trata lo mismo que `apartados-3.jsonl` con otros ejemplos. Cada caso son de una a cinco llamadas al modelo.

```bash
python3 medir.py casos/desarrollo.jsonl "$HOME/.cache/respuestas.jsonl"
```
