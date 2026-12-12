"""The fixed query set of scripts/bench_agents.py: 100 intents, each asked in English and Spanish.

One intent per line: category | English query | Spanish query | evidence | authority domains
- evidence: groups joined by " && "; every group must match (regex, case and accents ignored).
  The groups hold the answer, so a page that only repeats the question does not pass.
- authority domains: comma separated suffixes, may be empty.
Categories in FRESH are time-sensitive: recency of the sources is measured for them.
The queries are written by hand to look like agent lookups; they are not taken from user logs.
"""

import hashlib

FRESH = {"news", "release"}

_DATA = r"""
tech|rust std HashMap entry API insert if missing|rust HashMap entry insertar si no existe|or_insert && hashmap|doc.rust-lang.org,stackoverflow.com
tech|python asyncio run tasks concurrently and collect results|python asyncio ejecutar tareas en paralelo y recoger resultados|gather\(|TaskGroup && asyncio|docs.python.org,stackoverflow.com
tech|git undo last commit but keep changes|git deshacer el ultimo commit sin perder cambios|reset (--soft|--mixed)? ?HEAD[~^] && git|git-scm.com,stackoverflow.com,atlassian.com
tech|docker compose wait for database healthcheck before starting app|docker compose esperar a que la base de datos este lista antes de arrancar|service_healthy && depends_on|docs.docker.com
tech|nginx reverse proxy websocket headers|nginx proxy inverso cabeceras para websocket|proxy_set_header\s+Upgrade && websocket|nginx.org,nginx.com,f5.com
tech|HTTP status code 429 meaning|que significa el codigo de estado HTTP 429|too many requests|developer.mozilla.org,rfc-editor.org
tech|CSS center a div with flexbox|centrar un div con flexbox CSS|justify-content:?\s*center && align-items|developer.mozilla.org,css-tricks.com
tech|JavaScript debounce vs throttle difference|diferencia entre debounce y throttle en JavaScript|debounc && throttl && delay|wait|interval|retardo|espera|intervalo|developer.mozilla.org
tech|SQL difference between WHERE and HAVING|diferencia entre WHERE y HAVING en SQL|having && group by && aggregat|agregad|agregacion|
tech|PostgreSQL create index without locking table|PostgreSQL crear indice sin bloquear la tabla|create index concurrently|concurrently|postgresql.org
tech|linux find which process is using a port|linux saber que proceso esta usando un puerto|lsof -i|ss -[a-z]*p|netstat -[a-z]*p|fuser && port|puerto|
tech|TypeScript satisfies operator what it does|para que sirve el operador satisfies en TypeScript|satisfies && type|tipo && infer|typescriptlang.org
tech|React useEffect cleanup function when does it run|cuando se ejecuta la funcion de limpieza de useEffect en React|unmount|desmont && before|antes && useEffect|react.dev
tech|Kubernetes liveness vs readiness probe|diferencia entre liveness y readiness probe en Kubernetes|restart|reinici && traffic|trafico|endpoints|kubernetes.io
tech|OAuth 2.0 PKCE flow code verifier code challenge|flujo OAuth PKCE code verifier y code challenge|code_challenge && code_verifier && S256|oauth.net,rfc-editor.org,auth0.com
tech|OWASP recommended password hashing algorithm|algoritmo recomendado por OWASP para guardar contrasenas|argon2id|owasp.org
tech|what is the default port of Redis|cual es el puerto por defecto de Redis|6379 && redis|redis.io
tech|SSH generate ed25519 key command|comando para generar una clave SSH ed25519|ssh-keygen -t ed25519|github.com,docs.github.com,openssh.com
tech|bash set -euo pipefail meaning|que hace set -euo pipefail en bash|unset|no definid|undefined && pipefail && exit|salir|termina|gnu.org,stackoverflow.com
tech|regex lookahead syntax example|ejemplo de sintaxis lookahead en expresiones regulares|\(\?= && lookahead|anticipacion|developer.mozilla.org,regular-expressions.info
tech|how does HTTP ETag revalidation work 304|como funciona la revalidacion con ETag y 304|if-none-match && 304|developer.mozilla.org
tech|SQLite enable WAL journal mode|activar modo WAL en SQLite|journal_mode\s*=\s*wal|sqlite.org
tech|Go context with timeout cancel example|ejemplo de context con timeout en Go|context\.WithTimeout && cancel|go.dev,pkg.go.dev
tech|Model Context Protocol stdio transport message format|formato de mensajes del transporte stdio en Model Context Protocol|json-?rpc && newline|salto de linea|nueva linea|delimited|modelcontextprotocol.io
tech|pandas merge two dataframes left join|pandas unir dos dataframes con left join|how\s*=\s*.left && merge|pandas.pydata.org
fact|year the Berlin Wall fell|en que ano cayo el muro de Berlin|1989 && berlin|britannica.com,wikipedia.org
fact|height of Mount Teide in metres|altura del Teide en metros|3[ .,]?71[578] && teide|wikipedia.org,spain.info
fact|who wrote One Hundred Years of Solitude|quien escribio Cien anos de soledad|garcia marquez && solitude|soledad|wikipedia.org,britannica.com
fact|speed of light in vacuum exact value|valor exacto de la velocidad de la luz en el vacio|299[ .,]?792[ .,]?458|wikipedia.org,nist.gov,bipm.org
fact|capital of Australia|capital de Australia|canberra && australia|wikipedia.org,britannica.com
fact|boiling point of ethanol celsius|punto de ebullicion del etanol en grados|78[.,][0-9] && etanol|ethanol|wikipedia.org,nist.gov
fact|when was the Alhambra declared World Heritage|en que ano fue declarada la Alhambra patrimonio de la humanidad|1984 && alhambra|unesco.org,wikipedia.org
fact|author of the theory of general relativity year published|ano de publicacion de la relatividad general de Einstein|1915|1916 && einstein|wikipedia.org,britannica.com
fact|population of Iceland|poblacion de Islandia|3[5-9][0-9][ .,]?[0-9]{3}|4[0-9]{2}[ .,]?000|(3[89]0|400) (thousand|mil) && iceland|islandia|statice.is,wikipedia.org
fact|longest river in Europe length|rio mas largo de Europa longitud|volga && 3[ .,]?[5-7][0-9]{2}|wikipedia.org,britannica.com
fact|who painted Las Meninas and when|quien pinto Las Meninas y cuando|velazquez && 1656|museodelprado.es,wikipedia.org
fact|chemical symbol and atomic number of tungsten|simbolo quimico y numero atomico del wolframio|74 && tungsten|wolfram|wolframio|tungsteno|wikipedia.org
fact|first human on the Moon date|fecha en que el primer humano piso la Luna|1969 && armstrong|nasa.gov,wikipedia.org
fact|currency used in Switzerland|moneda oficial de Suiza|swiss franc|franco suizo|chf|snb.ch,wikipedia.org
fact|year Spain joined the European Union|en que ano entro Espana en la Union Europea|1986 && spain|espana|europa.eu,wikipedia.org
science|Attention Is All You Need paper arXiv|articulo Attention Is All You Need arXiv|1706\.03762|vaswani && transformer|arxiv.org
science|CRISPR Cas9 Nobel Prize winners year|premio Nobel por CRISPR Cas9 ganadoras y ano|2020 && doudna && charpentier|nobelprize.org
science|BERT paper pre-training of deep bidirectional transformers authors|autores del articulo BERT transformers bidireccionales|devlin && bidirectional|bidireccional|arxiv.org,aclanthology.org
science|James Webb Space Telescope launch date|fecha de lanzamiento del telescopio James Webb|(25 (de )?dec|december 25|25 de diciembre|2021-12-25) && 2021|nasa.gov,esa.int
science|IPCC AR6 human caused warming estimate degrees|calentamiento causado por el ser humano segun el IPCC AR6 en grados|1[.,][01]7? ?(°|º|degrees|grados)? ?c && ipcc|ipcc.ch
science|half-life of carbon 14|periodo de semidesintegracion del carbono 14|5[ .,]?(700|730) && carbon|wikipedia.org,nist.gov
science|how does mRNA vaccine work|como funciona una vacuna de ARNm|mrna|arnm|arn mensajero && spike|espicula|proteina s|cdc.gov,who.int,nih.gov
science|LoRA low-rank adaptation paper|articulo LoRA adaptacion de bajo rango|2106\.09685|hu && low-rank|bajo rango|arxiv.org
health|recommended weekly physical activity adults WHO|actividad fisica semanal recomendada para adultos segun la OMS|150 && 300|75 && minut|who.int
health|maximum daily caffeine intake healthy adults EFSA FDA|consumo maximo diario de cafeina en adultos sanos|400 ?mg && caffeine|cafeina|efsa.europa.eu,fda.gov,aesan.gob.es
health|ibuprofen maximum over the counter daily dose adults|dosis maxima diaria de ibuprofeno sin receta en adultos|1[ .,]?200 ?mg && ibuprofe|nhs.uk,aemps.gob.es,medlineplus.gov
health|normal resting heart rate adults|frecuencia cardiaca normal en reposo en adultos|60 ?(to|a|-|y|–) ?100 && heart|cardiac|heart.org,mayoclinic.org,medlineplus.gov
health|symptoms of stroke FAST acronym|sintomas de un ictus metodo rapido|face|cara && arm|brazo && speech|habla|nhs.uk,stroke.org,cdc.gov
health|hours of sleep recommended for teenagers|horas de sueno recomendadas para adolescentes|8 ?(to|a|-|–|y) ?10 && sleep|sueno|dormir|cdc.gov,aasm.org
legal|GDPR deadline to notify a personal data breach|plazo para notificar una brecha de datos personales RGPD|72 (hours|horas)|eur-lex.europa.eu,gdpr-info.eu,aepd.es
legal|EU right of withdrawal online purchase days|derecho de desistimiento en compras online cuantos dias|14 (days|dias)|europa.eu,boe.es
legal|legal warranty period goods Spain 2022 reform|plazo de garantia legal de productos en Espana desde 2022|3 (years|anos)|tres anos|three years && warrant|garantia|guarantee|boe.es,consumo.gob.es
legal|EU AI Act prohibited practices application date|fecha de aplicacion de las practicas prohibidas del Reglamento de IA|(2 (de )?feb|february 2|2025-02-02) && 2025|europa.eu,artificialintelligenceact.eu
legal|MIT license obligations when redistributing|obligaciones de la licencia MIT al redistribuir|copyright notice|aviso de copyright|aviso de derechos && permission|permiso|licen|opensource.org,choosealicense.com
legal|Schengen 90 180 days rule short stay|regla Schengen 90 dias de cada 180|90 (days|dias) && 180 && (any|cualquier)|europa.eu
legal|modelo 303 VAT return quarterly filing deadline Spain|plazo de presentacion trimestral del modelo 303 de IVA|(1|1 and|1 al|20) && 20 && 303|agenciatributaria.es,agenciatributaria.gob.es
travel|Alhambra official ticket booking site|web oficial para comprar entradas de la Alhambra|alhambra && patronato && ticket|entrada|tickets.alhambra-patronato.es,alhambra-patronato.es
travel|Museo del Prado opening hours|horario del Museo del Prado|10[:.h]00 && (20|8)[:.h]00 ?(pm)? && prado|museodelprado.es
travel|how to get from Madrid Barajas airport to city centre by metro|como ir del aeropuerto de Barajas al centro en metro|(line|linea|l) ?8 && nuevos ministerios|metromadrid.es,aena.es
travel|Japan Rail Pass who is eligible|quien puede comprar el Japan Rail Pass|temporary visitor|visitante temporal|estancia temporal|short[- ]term|japanrailpass.net,japan.travel
travel|Sagrada Familia architect and construction start year|arquitecto de la Sagrada Familia y ano de inicio de las obras|gaudi && 1882|sagradafamilia.org,wikipedia.org
travel|Machu Picchu altitude above sea level|altitud de Machu Picchu sobre el nivel del mar|2[ .,]?4[0-9]0 && machu|unesco.org,wikipedia.org
travel|Iceland ring road length kilometres|longitud de la carretera circular de Islandia|1[ .,]?3[0-9]{2} ?(km|kilomet)|road.is,visiticeland.com,wikipedia.org
travel|Camino de Santiago Frances distance from Saint Jean Pied de Port|kilometros del Camino Frances desde Saint Jean Pied de Port|7[5-9][0-9] ?(km|kilomet)|800 ?(km|kilomet)|
travel|ETIAS who needs it and cost|ETIAS quien lo necesita y cuanto cuesta|(€ ?(7|20)\b|\b(7|20) ?(€|eur)) && etias|europa.eu
travel|voltage and plug type in the United Kingdom|voltaje y tipo de enchufe en Reino Unido|230 ?v && type g|tipo g|
travel|best time to see northern lights in Tromso|mejor epoca para ver auroras boreales en Tromso|september|septiembre && march|marzo && troms|visittromso.no,visitnorway.com
travel|Venice access fee day trippers|tasa de acceso a Venecia para visitantes de un dia|(5|10) ?(€|euro)|€ ?(5|10) && veni|veneci|comune.venezia.it,cda.ve.it
product|Raspberry Pi 5 specifications RAM and CPU|especificaciones de Raspberry Pi 5 RAM y procesador|cortex-?a76 && 8 ?gb|raspberrypi.com
product|Framework Laptop repairability modular ports|portatil Framework puertos modulares reparabilidad|expansion card|tarjetas? de expansion && framework|frame.work
product|USB4 maximum bandwidth|ancho de banda maximo de USB4|(40|80) ?gb(ps|/s|it) && usb ?4|usb.org,wikipedia.org
product|Wi-Fi 7 802.11be key features 320 MHz MLO|caracteristicas de Wi-Fi 7 canales de 320 MHz y MLO|320 ?mhz && mlo|multi-link && 4096|4k[- ]?qam|wi-fi.org
product|Kindle Paperwhite water resistance rating|resistencia al agua del Kindle Paperwhite|ipx8 && paperwhite|amazon.com,amazon.es
product|OLED vs QLED difference|diferencia entre OLED y QLED|self-emissive|self-lit|emit|luz propia|autoemisiv && backlight|retroilumin|rtings.com
product|LiFePO4 vs NMC battery cycle life|ciclos de vida de baterias LiFePO4 frente a NMC|lifepo4|lfp && nmc && [0-9][ .,]?000 (cycles|ciclos)|batteryuniversity.com
news|latest Nobel Prize in Physics winners|ganadores del ultimo premio Nobel de Fisica|(2026|2025) && nobel && physics|fisica|nobelprize.org
news|European Central Bank latest interest rate decision|ultima decision de tipos de interes del Banco Central Europeo|(deposit|deposito) && [0-9][.,][0-9]{1,2} ?(%|per ?cent|por ciento) && 2026|ecb.europa.eu
news|latest Artemis mission news|ultimas noticias de la mision Artemis|artemis (ii|iii|2|3) && 2026|nasa.gov,esa.int
news|COP climate summit 2026 host and outcome|cumbre del clima COP 2026 sede y resultado|cop ?31 && antalya|turkey|turquia|unfccc.int
news|FIFA World Cup 2026 champion|campeon del Mundial de futbol 2026|(world cup|mundial) && 2026 && (won|win|champion|campeon|gano|beat|vencio) && (?<![0-9-])[0-7] ?[-–] ?[0-7](?![0-9-])|fifa.com
news|Spain minimum wage 2026 amount|salario minimo interprofesional 2026 en Espana|(1[ .,]?2[0-9]{2}) ?(€|euro)|€ ?1[ .,]?2[0-9]{2} && 2026|boe.es,mites.gob.es,lamoncloa.gob.es
news|recent critical OpenSSL security advisory|aviso de seguridad reciente de OpenSSL|cve-202[56]-[0-9]{4,} && openssl|openssl.org,openssl-library.org,nvd.nist.gov
health|how much water should an adult drink per day EFSA|cuanta agua debe beber un adulto al dia segun la EFSA|2([.,]0)? ?(l\b|litres|liters|litros) && 2[.,]5 ?(l\b|litres|liters|litros)|efsa.europa.eu
fact|number of bones in the adult human body|cuantos huesos tiene el cuerpo humano adulto|206 && bones|huesos|wikipedia.org,britannica.com,medlineplus.gov
science|AlphaFold Nobel Prize in Chemistry 2024 laureates|premio Nobel de Quimica 2024 AlphaFold galardonados|hassabis && jumper && baker|nobelprize.org
product|Steam Deck OLED screen refresh rate|frecuencia de refresco de la pantalla de Steam Deck OLED|90 ?hz && oled|steamdeck.com,store.steampowered.com
tech|curl follow redirects flag|opcion de curl para seguir redirecciones|--location && redirect|redirec|curl.se,everything.curl.dev
release|latest stable Python version release|ultima version estable de Python|3\.1[4-9]\.[0-9]+ && python|python.org,endoflife.date
release|latest stable Rust release|ultima version estable de Rust|1\.(9[0-9]|1[0-9]{2})(\.[0-9])? && rust|blog.rust-lang.org,rust-lang.org,github.com,endoflife.date
release|current Node.js LTS version|version LTS actual de Node.js|(v|node(\.js)? )?2[4-9](\.[0-9]+)* && lts|nodejs.org,endoflife.date
release|latest PostgreSQL major release|ultima version principal de PostgreSQL|postgresql 1[89]|postgresql.org 1[89]|postgresql.org,endoflife.date
release|latest Ubuntu LTS release|ultima version LTS de Ubuntu|26\.04 && lts|ubuntu.com,canonical.com,endoflife.date
release|latest Debian stable version codename|nombre en clave de la version estable actual de Debian|trixie && 13|debian.org,endoflife.date
release|latest Kubernetes release version|ultima version publicada de Kubernetes|1\.3[4-9](\.[0-9]+)? && kubernetes|kubernetes.io,github.com,endoflife.date
release|latest React major version|ultima version principal de React|react (v|version )?19|19\.[0-9]+\.[0-9]+|react.dev,github.com
"""


def _parse_line(line):
    """The evidence column may hold "|" alternations: split the two queries from the left and the
    domains from the right."""
    cat, en, es, rest = line.split("|", 3)
    evidence, domains = rest.rsplit("|", 1)
    return cat, en, es, evidence.split(" && "), [d for d in domains.split(",") if d]


def queries():
    out = []
    lines = [x for x in _DATA.strip().splitlines() if x.strip()]
    for n, line in enumerate(lines, 1):
        cat, en, es, evidence, domains = _parse_line(line)
        for lang, text in (("en", en), ("es", es)):
            out.append({"id": f"{n:03d}-{lang}", "intent": n, "lang": lang, "cat": cat, "query": text,
                        "evidence": evidence, "domains": domains, "fresh": cat in FRESH})
    return out


def set_hash():
    return hashlib.sha256(_DATA.encode()).hexdigest()[:12]
