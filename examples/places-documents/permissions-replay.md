# Permisos reutilizables y procedencia por campo

La selección de `documents` ya exigía autorización en `6a6cc6b`. Que el
índice encuentre un sitio no permite abrirlo. La lista del operador está
vacía por defecto y requiere una decisión explícita de quien administra la
configuración. Un permiso para una sola entidad debe seguir en
`[[documents.sources]]`. Los requisitos y la precedencia se explican en
[Public documents](../../docs/PUBLIC_DOCUMENTS.md#reuse-an-existing-publisher-grant).

## Comparación frente a 4bb55ab

25 solicitudes sintéticas por binario, una ronda con caché nueva por petición,
presupuesto de 3000 ms, CLI debug sin impersonación y red aislada. El servidor
local simula el índice, Photon, robots y el publicador. No se usaron destinos,
resultados ni datos de la muestra independiente ni de la reserva.

Las solicitudes fueron idénticas. La configuración nueva habilita únicamente
en los controles indicados el permiso reutilizable para `publisher.test`.
El binario anterior carecía de esa opción y recibió la configuración original.
Esa diferencia mide el efecto de disponer de autorización, no una mejora
espontánea del índice. Las pruebas de registro y catálogo usan las mismas
fuentes y permisos en ambas versiones.

| Etapa | Antes | Después |
|---|---:|---:|
| Candidatos de documento retenidos | 15 | 14 |
| Selecciones | 4 | 12 |
| Lecturas del cuerpo con HTTP 200 | 4 | 11 |
| Solicitudes con cita de identidad | 3 | 8 |
| Solicitudes con identidad y detalles entre las 3 que pedían ambos | 0 | 1 |
| Lecturas con permiso de registro fuera de ámbito | 2 | 0 |
| Registros Photon devueltos en 7 controles | 4 | 4 |
| Registros con contradicción de país aceptados | 1 | 0 |
| Mediana / máximo de pared del CLI en ms | 57 / 85 | 63 / 99 |

- **Permiso de dominio.** Tres documentos con afirmación explícita de sede
  en inglés, portugués y español dieron una cita de identidad cada uno. El
  permiso explícito por solicitud siguió funcionando en ambos binarios. No
  hubo lectura del cuerpo sin permiso, con lista incompatible, sin búsqueda,
  en modo de vistas previas ni con denegación de robots.
- **Verificación.** Una sede en otro país y un texto demasiado corto quedaron
  sin cita. De las tres páginas que pedían dos facetas, una aportó ambas,
  otra solo identidad y la versión compacta fusionó el encabezado con los
  párrafos y quedó sin verificar (desde la separación de bloques minificados
  se lee como la primera; véase [la comparación](verification-replay.md)). Una coincidencia de términos no acredita
  la vigencia del contenido.
- **Registro.** El tokenizador eliminaba los calificadores ES y DE. El permiso
  para una entidad en una ciudad de España alcanzaba por error a la petición
  de la misma ciudad en Alemania y a la petición sin país. Ambas lecturas
  desaparecieron. Se preservó ES y se recuperó la variante equivalente Spain.
- **Catálogo.** Se recuperó un registro con código de país sin etiqueta y se
  rechazó otro cuya etiqueta y código se contradecían. Se mantuvieron el país
  correcto, la desambiguación entre dos objetos y la abstención ante país
  incompatible o ausente en consultas calificadas. La consulta sin país
  conserva su registro con advertencia. No permite excluir un homónimo mundial.
  Los registros nunca cubrieron facetas editoriales.

Los tiempos corresponden al proceso completo local y no predicen la latencia
en Internet. Los controles conocidos no estiman la cobertura en destinos nuevos.

## Reproducción

Compilar ambos binarios en sus respectivos árboles con las mismas opciones.
Usar el script de esta revisión en las dos ejecuciones. Linux requiere
espacios de nombres de usuario, Python 3, OpenSSL, ip, mount y setpriv.

```sh
cargo build --offline --locked --no-default-features --features web-engines,scrape -p pirgano
for version in before current; do
  export PIRGANO_FIXTURE_BUILD="$version"
  export PIRGANO_FIXTURE_BIN="$PWD/target/debug/pirgano"
  if [ "$version" = before ]; then export PIRGANO_FIXTURE_BIN="$BEFORE_BIN"; fi
  PIRGANO_FIXTURE_PERMISSIONS=1 unshare --user --map-current-user --net --mount --propagation private --keep-caps \
    sh -ec 'ip link set lo up; exec python3 examples/places-documents/locality-replay.py'
done
```

Definir `BEFORE_BIN` con la ruta del ejecutable de `4bb55ab`. Cada ejecución
imprime el directorio de `rows.json` con solicitudes, respuestas y peticiones
HTTP observadas. Omitir `PIRGANO_FIXTURE_PERMISSIONS` ejecuta la batería
anterior de 103 escenarios sobre la versión actual.
