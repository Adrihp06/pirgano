# Borradores de lugares con fuentes comprobables

Este ejemplo experimental para Linux usa Pírgano para localizar páginas y un modelo de texto para preparar borradores privados en inglés y español. No publica nada. Revisa los resultados antes de usarlos.

## Antes de empezar

Necesitas Python 3.11 o posterior, Bash, Pírgano con `places-batch --sources` y un cliente compatible con la interfaz JSON de Pi. El cliente debe aceptar `--no-tools`, `--no-session`, `--thinking` y `--system-prompt`. Usa un perfil aislado sin herramientas, extensiones ni contexto de proyecto. Configura las credenciales mediante el cliente.

La búsqueda consulta servicios externos, incluidos Wikidata y Overpass. El proveedor del modelo recibe datos del lugar y texto de las páginas. Utiliza únicamente datos que puedas compartir y revisa los límites, costes y condiciones de cada servicio. Configura el agente de usuario y el servidor Overpass en una copia de `ejemplo.toml`.

## Ejecución

Desde esta carpeta, indica el identificador de modelo que admite tu cliente y una ruta de salida privada fuera del repositorio.

```bash
export FICHAS_MODELO=proveedor/modelo
export FICHAS_PI=pi-vanilla
export FICHAS_SIMULTANEAS=2 FICHAS_POR_MINUTO=15
./fichas.sh catalogo.jsonl "$HOME/.cache/borradores" 1 ejemplo.toml
```

El catálogo es JSONL con un objeto por línea. Ejemplo ficticio

```json
{"id":"a","nombre":"Museo de ejemplo","tipo":"museum","pais":"ES","lat":"0","lon":"0"}
```

Los campos opcionales son `alias`, `web_catalogo`, `localidad`, `wikidata` y `osm`. El número indica cuántas filas tomar desde el principio. Los identificadores deben ser únicos y contener solo letras ASCII, dígitos, guiones y guiones bajos. Se conservan las entradas sin web y los resultados vacíos. Repetir el comando permite reanudar. Usa otro directorio al cambiar de configuración, modelo o instrucciones.

## Comprobaciones y resultados

1. Pírgano identifica el lugar y busca fuentes. Se apartan las identidades dudosas. Solo se consulta Wikipedia en inglés y español cuando hay identidad.
2. El modelo filtra cada página, incluso las pendientes de confirmar. Extrae hechos y datos prácticos con citas. Los guiones comprueban cifras y texto y el modelo revisa el contexto.
3. La redacción recibe únicamente hechos seleccionados. Se revisan las frases, la traducción y las condiciones prácticas contra las páginas. La última comprobación copia el tramo literal de la página guardada o descarta el dato.
4. Consulta **borradores.jsonl** para el resultado en orden, con estado, fecha, fuentes, fragmentos y exclusiones. Los archivos de `lugares/` y `registro.jsonl` son intermedios. Las páginas en `paginas/` permiten revisar la evidencia. No las redistribuyas. Los registros de uso son `llamadas.jsonl` y `audit-llamadas.jsonl`.

La literalidad de una cita no garantiza que la interpretación sea correcta. Las revisiones automáticas pueden repetir el mismo error. Los fallos técnicos pueden interrumpir el lote. Comprueba el código de salida antes de leer el resultado.

## Pruebas sin red ni modelo

```bash
python3 test_verifica.py
python3 -m unittest test_seleccion
```
