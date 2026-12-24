# Borradores de lugares con fuentes comprobables

Este ejemplo experimental para Linux usa Pírgano para localizar páginas y un modelo de texto para preparar borradores privados en inglés y español. No publica nada. Revisa los resultados antes de usarlos.

## Antes de empezar

Necesitas Python 3.11 o posterior, Bash, Pírgano con `places-batch --sources` y un cliente compatible con la interfaz JSON de Pi. El cliente debe aceptar `--thinking`, `--system-prompt` y las opciones de aislamiento de `modelo.py`. Cada llamada se hace sin herramientas, extensiones, MCP, habilidades, plantillas, contexto, temas ni sesión, porque el texto de las páginas no es de fiar. La página entra por la entrada estándar, que se cierra al terminar. Configura las credenciales mediante el cliente.

La búsqueda consulta servicios externos, incluidos Wikidata y Overpass. El proveedor del modelo recibe datos del lugar y texto de las páginas. Utiliza únicamente datos que puedas compartir y revisa los límites, costes y condiciones de cada servicio. Configura el agente de usuario y el servidor Overpass en una copia de `ejemplo.toml`.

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

1. Pírgano identifica el lugar y busca fuentes. Se apartan las identidades dudosas. Solo se consulta Wikipedia en inglés y español cuando hay identidad.
2. El modelo filtra cada página, incluso las pendientes de confirmar. Extrae hechos y datos prácticos con citas. Los guiones comprueban cifras y texto y el modelo revisa el contexto.
3. La auditoría recibe el texto y todas las páginas aceptadas del lugar. El modelo dice qué es el sujeto, con las palabras literales en que se apoya, y si cada actividad mencionada sigue vigente, ha cesado o no consta, con la cita de apoyo y la de cualquier cierre. El código comprueba que las citas existen, que la página nombra el lugar y que un uso actual procede de una página propia leída con el lote. Lo que no se comprueba queda en duda.
4. La redacción recibe únicamente hechos seleccionados. Se revisan las frases, la traducción y las condiciones prácticas contra las páginas. La última comprobación copia el tramo literal de la página guardada o descarta el dato.
5. Consulta **salida.jsonl** para el resultado en orden. **borradores.jsonl** conserva el estado, la fecha, las fuentes, los fragmentos y las exclusiones de la etapa anterior. Los archivos de `lugares/` y `registro.jsonl` son intermedios. Las páginas en `paginas/` permiten revisar la evidencia. No las redistribuyas. Los registros de uso son `llamadas.jsonl` y `audit-llamadas.jsonl`.

La literalidad de una cita no garantiza que la interpretación sea correcta. Las revisiones automáticas pueden repetir el mismo error.

## Pruebas sin red ni modelo

```bash
python3 test_verifica.py
python3 -m unittest discover
```

## Medir la auditoría

`casos/` contiene lugares inventados en 14 idiomas, con parejas correctas y falsas. Ajusta las instrucciones solo con `desarrollo.jsonl` y reserva `apartados.jsonl` para el final. Cada caso es una llamada al modelo.

```bash
python3 medir.py casos/desarrollo.jsonl "$HOME/.cache/respuestas.jsonl"
```
