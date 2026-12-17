//! Low-cost lexical hints for web retrieval. Preserve literal queries and source text.
mod attribution;
use crate::engine::fold_basic;
pub(crate) use attribution::attribution_subject;
use std::borrow::Cow;
use std::collections::HashSet;

pub(crate) fn technical_alias(term: &str) -> Option<&'static str> {
    Some(match term {
        "puerto" => "port",
        "defecto" | "predeterminado" => "default",
        "cabeceras" | "encabezados" => "headers",
        "cabecera" | "encabezado" => "header",
        "inverso" => "reverse",
        "tabla" => "table",
        "indice" => "index",
        "crear" => "create",
        "instalar" => "install",
        "actualizar" => "update",
        "eliminar" => "delete",
        "configurar" => "configure",
        "configuracion" => "configuration",
        "archivo" | "fichero" => "file",
        "directorio" => "directory",
        "carpeta" => "folder",
        "permisos" => "permissions",
        "proceso" => "process",
        "procesos" => "processes",
        "servidor" => "server",
        "memoria" => "memory",
        "conexion" => "connection",
        "conexiones" => "connections",
        "clave" => "key",
        "contrasena" => "password",
        "tiempo" => "time",
        "espera" => "wait",
        "revalidacion" => "revalidation",
        "solicitud" | "peticion" => "request",
        "respuesta" => "response",
        "peticiones" => "requests",
        "funcion" => "function",
        "dependencias" => "dependencies",
        "versiones" => "versions",

        "entorno" => "environment",
        "entornos" => "environments",
        "consulta" => "query",
        "consultas" => "queries",
        "contenedor" => "container",
        "contenedores" => "containers",
        "biblioteca" => "library",
        "paquete" => "package",
        "paquetes" => "packages",
        "redes" => "networks",
        "seguridad" => "security",
        "ejemplo" => "example",
        "ejemplos" => "examples",
        "comando" => "command",
        "comandos" => "commands",
        "ejecutar" | "ejecuta" | "ejecutan" | "correr" => "run",
        "tarea" => "task",
        "tareas" => "tasks",
        "paralelo" | "paralela" | "paralelamente" => "parallel",
        "concurrente" | "concurrentes" => "concurrent",
        "concurrencia" => "concurrency",
        "recoger" | "recolectar" | "recolecta" => "collect",
        "obtener" => "get",
        "resultado" => "result",
        "resultados" => "results",
        "insertar" | "inserta" => "insert",
        "existe" | "existen" => "exists",
        "deshacer" => "undo",
        "ultimo" | "ultima" | "ultimos" | "ultimas" => "last",
        "perder" => "lose",
        "cambio" => "change",
        "cambios" => "changes",
        "esperar" | "espere" => "wait",
        "arrancar" | "iniciar" | "empezar" => "start",
        "crea" => "create",
        "creacion" => "creation",
        "indices" => "indexes",
        "indexar" => "index",
        "bloquear" | "bloquea" | "bloqueo" => "lock",
        "tablas" => "tables",
        "puertos" => "ports",
        "funciones" => "functions",
        "funciona" | "funcionan" => "work",
        "limpieza" => "cleanup",
        "diferencia" | "diferencias" => "difference",
        "significa" | "significado" => "meaning",
        "activar" | "activa" | "habilitar" => "enable",
        "habilitado" => "enabled",
        "desactivar" => "disable",
        "modo" => "mode",
        "redireccion" | "redirigir" => "redirect",
        "redirecciones" => "redirects",
        "opcion" => "option",
        "opciones" => "options",
        "generar" | "genera" => "generate",
        "claves" => "keys",
        "formato" | "formatear" => "format",
        "mensaje" => "message",
        "mensajes" => "messages",
        "transporte" => "transport",
        "flujo" | "flujos" => "flow",
        "algoritmo" => "algorithm",
        "algoritmos" => "algorithms",
        "recomendado" | "recomendada" => "recommended",
        "recomendar" => "recommend",
        "guardar" | "almacenar" => "store",
        "guardado" => "storage",
        "contrasenas" => "passwords",
        "revalidar" => "revalidate",
        "codigo" => "code",
        "codigos" => "codes",
        "estado" => "status",
        "estados" => "statuses",
        "expresion" => "expression",
        "sintaxis" => "syntax",
        "unir" | "une" | "combinar" => "merge",
        "encontrar" | "buscar" | "busca" => "find",
        "usar" => "use",
        "usando" => "using",
        "servidores" => "servers",
        "inversa" => "reverse",
        "respuestas" => "responses",
        "archivos" => "files",
        "variable" => "variable",
        "variables" => "variables",
        "linea" => "line",
        "disco" => "disk",
        "vulnerabilidad" => "vulnerability",
        "vulnerabilidades" => "vulnerabilities",
        "autenticacion" => "authentication",
        "autorizacion" => "authorization",
        "permiso" => "permission",
        "prueba" | "probar" => "test",
        "pruebas" => "tests",
        "error" => "error",
        "errores" => "errors",
        "depurar" => "debug",
        "depuracion" => "debugging",
        "operador" => "operator",
        "operadores" => "operators",
        "instruccion" => "statement",
        "centrar" => "center",
        "asignar" => "assign",
        "puntero" => "pointer",
        "cadena" => "string",
        "lectura" => "read",
        "escritura" => "write",
        "origen" => "source",
        "ramas" => "branches",
        "rama" => "branch",
        "objeto" => "object",
        "objetos" => "objects",
        "array" | "arreglo" => "array",
        "estructura" => "structure",
        "modulo" => "module",
        "practicas" => "practices",
        "atributo" => "attribute",
        "parametro" => "parameter",
        "seleccionar" => "select",
        "poner" => "set",
        "permitir" => "allow",
        "seguimiento" => "tracking",
        "instalacion" => "installation",
        "actualizacion" => "update",
        "navegador" => "browser",
        "sin" => "without",
        "no" => "not",
        _ => return None,
    })
}

pub(crate) fn technical(query: &str) -> bool {
    query.split_whitespace().any(|token| {
        matches!(
            token
                .trim_matches(|c: char| !c.is_alphanumeric())
                .to_ascii_lowercase()
                .as_str(),
            "javascript"
                | "python"
                | "python3"
                | "nodejs"
                | "node.js"
                | "rust"
                | "typescript"
                | "docker"
                | "kubernetes"
                | "kubectl"
                | "k8s"
                | "linux"
                | "nginx"
                | "apache"
                | "redis"
                | "postgres"
                | "postgresql"
                | "mysql"
                | "sqlite"
                | "mongodb"
                | "sql"
                | "http"
                | "https"
                | "etag"
                | "websocket"
                | "git"
                | "curl"
                | "bash"
                | "pandas"
                | "numpy"
                | "react"
                | "owasp"
                | "oauth"
                | "css"
                | "html"
                | "php"
                | "golang"
                | "mcp"
                | "github"
                | "tls"
                | "dns"
        )
    }) || (query.contains(' ')
        && query
            .to_ascii_lowercase()
            .contains("model context protocol"))
}

/// English equivalents for scoring technical passages locally. Never supply
/// new query text to a provider, and keep explicit operators and literals intact.
pub fn technical_aliases(query: &str) -> impl Iterator<Item = &'static str> + '_ {
    let enabled = !query.contains(['"', ':', '/', '|', '='])
        && !query
            .split_whitespace()
            .any(|t| t.starts_with(['-', '+']) || matches!(t, "OR" | "NOT" | "AND"))
        && technical(query);
    query
        .split(|c: char| !c.is_alphanumeric())
        .filter_map(move |word| {
            if !enabled || word.is_empty() {
                return None;
            }
            let folded = fold_basic(word);
            technical_alias(&folded)
                .filter(|alias| *alias != folded && !matches!(*alias, "without" | "not"))
        })
}

/// A setting belongs to a project, not to a package named after the setting.
/// Only reduce the query when all words have an unambiguous role. Leave
/// multi-product, versioned, negated and literal expressions untouched.
pub(crate) struct ProjectSetting<'a> {
    pub project: &'a str,
    pub attribute: &'static str,
}

impl ProjectSetting<'_> {
    fn english(&self) -> String {
        format!("{} default {}", self.project, self.attribute)
    }
}

pub(crate) fn project_setting(query: &str) -> Option<ProjectSetting<'_>> {
    let mut project = None;
    let mut attribute = None;
    let mut default = false;
    for token in query.trim_matches(['¿', '?', ' ']).split_whitespace() {
        let word = fold_basic(token);
        let key = match word.as_str() {
            "what" | "which" | "is" | "the" | "of" | "for" | "de" | "el" | "la" | "por"
            | "cual" | "es" | "qual" | "e" | "o" | "do" | "da" | "di" | "il" | "su" | "le"
            | "par" | "quel" | "quelle" | "est" | "du" | "von" | "der" | "die" | "das" | "ist"
            | "was" => continue,
            "default" | "defecto" | "predeterminado" | "predeterminada" | "predefinito"
            | "predefinita" | "defaut" | "padrao" => {
                default = true;
                continue;
            }
            // A known project name is a stronger signal than a general
            // technical keyword. Do not infer a project from a partial name.
            _ if project.is_none() && crate::providers::official_docs::project_name(token) => {
                project = Some(token);
                continue;
            }
            _ => word.as_str(),
        };
        let key = if let Some(compound) = key.strip_prefix("standard") {
            default = true;
            compound
        } else {
            key
        };
        let field = match key {
            "port" | "puerto" | "porta" => "port",
            "timeout" | "zeitlimit" => "timeout",
            "protocol" | "protocolo" | "protocole" | "protocollo" | "protokoll" => "protocol",
            "user" | "usuario" | "utente" | "utilisateur" | "benutzer" => "user",
            "encoding" | "codificacion" | "codifica" | "codierung" | "encodage" => "encoding",
            "configuration" | "configuracion" | "configurazione" | "configuracao"
            | "konfiguration" | "config" => "configuration",
            "format" | "formato" => "format",
            "directory" | "directorio" | "dossier" | "verzeichnis" => "directory",
            _ => return None,
        };
        if attribute.replace(field).is_some() {
            return None;
        }
    }
    default.then_some(ProjectSetting {
        project: project?,
        attribute: attribute?,
    })
}

/// One request, same limiter. Only shorten natural questions. For Spanish software
/// questions use English documentation terms when *all* the remaining words are
/// known or identifiers. Do not mix in a partial translation for unknown prose.
pub(crate) fn index_query<'a>(query: &'a str, lang: &str) -> Cow<'a, str> {
    let literal = || Cow::Borrowed(query);
    if query.contains(['"', '\'', ':', '/', '+', '|', '(', ')', '*', '='])
        || query
            .split_whitespace()
            .any(|s| s.starts_with('-') || matches!(s, "AND" | "OR" | "NOT"))
    {
        return literal();
    }
    if let Some(setting) = project_setting(query) {
        return Cow::Owned(setting.english());
    }
    let es_tech = technical(query)
        && (lang == "es"
            || query.split_whitespace().any(|w| {
                matches!(
                    fold_basic(w).as_str(),
                    "puerto"
                        | "crear"
                        | "configurar"
                        | "cabeceras"
                        | "servidor"
                        | "instalar"
                        | "como"
                        | "revalidacion"
                )
            }));
    let mut translated = false;
    let mut can_translate = es_tech;
    let mut native = Vec::new();
    let mut english = Vec::new();
    for token in query.split_whitespace() {
        let w = token.trim_matches(['¿', '?', '¡', '!', ',', ';']);
        let lower = fold_basic(w);
        if w.is_empty()
            || matches!(
                lower.as_str(),
                "que"
                    | "como"
                    | "cual"
                    | "cuales"
                    | "donde"
                    | "cuando"
                    | "es"
                    | "se"
                    | "de"
                    | "del"
                    | "la"
                    | "las"
                    | "el"
                    | "los"
                    | "un"
                    | "una"
                    | "en"
                    | "para"
                    | "por"
                    | "con"
                    | "y"
            )
        {
            continue;
        }
        native.push(w);
        if matches!(lower.as_str(), "sin" | "no") {
            can_translate = false;
        }
        if let Some(alias) = technical_alias(&lower) {
            translated |= alias != lower;
            english.push(alias);
        } else {
            can_translate &= technical(w)
                || w.chars().any(|c| c.is_ascii_digit() || c.is_uppercase())
                || matches!(
                    lower.as_str(),
                    "proxy" | "cache" | "json" | "api" | "tcp" | "udp" | "ssl"
                );
            english.push(w);
        }
    }
    if native.len() < 2 {
        return literal();
    }
    if translated && can_translate {
        Cow::Owned(english.join(" "))
    } else if lang == "es" && query.split_whitespace().count() > native.len() {
        Cow::Owned(native.join(" "))
    } else {
        literal()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn technical_defaults_route_to_one_project_only() {
        for (raw, expected) in [
            ("Standardbenutzer von PostgreSQL", "PostgreSQL default user"),
            (
                "Configurazione predefinita di Docker",
                "Docker default configuration",
            ),
            ("Porta padrão do nginx", "nginx default port"),
            ("Format par défaut de Git", "Git default format"),
            (
                "¿Cuál es el protocolo por defecto de Docker?",
                "Docker default protocol",
            ),
            ("default directory for Git", "Git default directory"),
            ("default port of Redis?", "Redis default port"),
            ("default user Node.js", "Node.js default user"),
            ("default encoding of GitLab", "GitLab default encoding"),
        ] {
            assert_eq!(localize_technical_query(raw), expected);
            assert_eq!(index_query(raw, "en"), expected);
        }
        for raw in [
            "Puerto de Valencia",
            "PostgreSQL port",
            "Git default config file",
            "nginx default port -proxy",
            "react to default port",
            "default port of git and curl",
            "default port +nginx",
            "default port Docker 2",
            "PostgreSQL or Redis default port",
            "PostgreSQL default port timeout",
            "PostgreSQL default user not admin",
            "default port \"Docker\"",
        ] {
            assert!(project_setting(raw).is_none(), "{raw}");
        }
    }
    #[test]
    fn intent_and_operators_survive() {
        assert_eq!(
            index_query("¿Cómo configurar el puerto de Docker?", "es"),
            "configure port Docker"
        );
        assert_eq!(
            index_query("PostgreSQL crear indice sin bloquear la tabla", "es"),
            "PostgreSQL crear indice sin bloquear tabla"
        );
        assert_eq!(
            index_query("¿Cuál es la población de São Paulo?", "es"),
            "población São Paulo"
        );
        for query in [
            "site:example.org el puerto",
            "el puerto -playa",
            "qué es C++",
            "la \"red\" de Git",
            "Python OR Rust",
            "cómo es Tokio",
            "la moneda de Suiza",
        ] {
            assert_eq!(index_query(query, "en"), query);
        }
        assert_eq!(
            index_query("el puerto de Valencia", "es"),
            "puerto Valencia"
        );
    }
}

fn clean_token(raw: &str) -> Option<String> {
    let mut token = raw.trim();
    token = token
        .trim_start_matches(|c: char| !c.is_alphanumeric() && !matches!(c, '-' | '+' | '.' | '#'));
    token = token.trim_end_matches(|c: char| !c.is_alphanumeric() && !matches!(c, '+' | '#'));
    if token.is_empty() || !token.chars().any(|c| c.is_alphanumeric()) {
        return None;
    }
    Some(token.to_string())
}

struct CleanedToken {
    raw: String,
    folded: Option<String>,
}

/// Normalizes a technical query for English-language indexes: removes conversational fillers
/// and translates common Spanish technical verbs, nouns and phrases to English. Product names,
/// code identifiers, flags and version numbers are preserved verbatim.
pub(crate) fn localize_technical_query(raw: &str) -> String {
    if raw.contains(['"', ':', '/', '|', '=']) {
        return raw.to_owned();
    }
    if let Some(setting) = project_setting(raw) {
        return setting.english();
    }
    let tokens: Vec<CleanedToken> = raw
        .split_whitespace()
        .filter_map(clean_token)
        .map(|raw| {
            let folded = raw
                .chars()
                .all(char::is_alphabetic)
                .then(|| crate::engine::fold_basic(&raw));
            CleanedToken { raw, folded }
        })
        .collect();
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut i = 0;
    while i < tokens.len() {
        let mut phrase_matched = false;
        for (needle, replacement) in PHRASES {
            let n = needle.len();
            if i + n <= tokens.len()
                && tokens[i..i + n]
                    .iter()
                    .zip(*needle)
                    .all(|(token, want)| token.folded.as_deref() == Some(*want))
            {
                for word in *replacement {
                    push_token(&mut out, &mut seen, word);
                }
                i += n;
                phrase_matched = true;
                break;
            }
        }
        if phrase_matched {
            continue;
        }
        let token = &tokens[i];
        if let Some(folded) = &token.folded {
            if !is_filler(folded) {
                if let Some(replacement) = technical_alias(folded) {
                    push_token(&mut out, &mut seen, replacement);
                } else {
                    push_token(&mut out, &mut seen, &token.raw);
                }
            }
        } else {
            push_token(&mut out, &mut seen, &token.raw);
        }
        i += 1;
    }
    cap_query(&out, 240)
}

fn push_token(out: &mut Vec<String>, seen: &mut HashSet<String>, token: &str) {
    let key = crate::engine::fold_basic(token);
    if seen.insert(key) {
        out.push(token.to_string());
    }
}

fn cap_query(tokens: &[String], max_chars: usize) -> String {
    let mut out = String::new();
    for token in tokens {
        let extra = usize::from(!out.is_empty());
        if !out.is_empty() && out.chars().count() + extra + token.chars().count() > max_chars {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        if out.is_empty() && token.chars().count() > max_chars {
            out.extend(token.chars().take(max_chars));
        } else {
            out.push_str(token);
        }
    }
    out
}

fn is_filler(word: &str) -> bool {
    matches!(
        word,
        "como"
            | "que"
            | "cual"
            | "cuales"
            | "donde"
            | "cuando"
            | "es"
            | "esta"
            | "este"
            | "se"
            | "el"
            | "la"
            | "los"
            | "las"
            | "un"
            | "una"
            | "de"
            | "del"
            | "en"
            | "al"
            | "con"
            | "por"
            | "para"
            | "y"
            | "a"
            | "puedo"
            | "quiero"
            | "hacer"
            | "saber"
            | "usando"
            | "how"
            | "what"
            | "which"
            | "does"
            | "the"
            | "an"
            | "to"
            | "for"
            | "of"
            | "is"
            | "and"
            | "using"
    )
}

const PHRASES: &[(&[&str], &[&str])] = &[
    (&["este", "lista"], &["ready"]),
    (&["este", "listo"], &["ready"]),
    (&["para", "que", "sirve"], &[]),
    (&["si", "no", "existe"], &["if", "not", "exists"]),
    (&["base", "de", "datos"], &["database"]),
    (&["bases", "de", "datos"], &["databases"]),
    (&["codigo", "de", "estado"], &["status", "code"]),
    (&["archivo", "de", "configuracion"], &["config", "file"]),
    (&["linea", "de", "comandos"], &["command", "line"]),
    (
        &["variables", "de", "entorno"],
        &["environment", "variables"],
    ),
    (&["seguridad", "informatica"], &["cybersecurity"]),
    (&["antes", "de"], &["before"]),
    (&["sin", "perder"], &["without", "losing"]),
    (&["sin", "bloquear"], &["without", "locking"]),
    (&["por", "defecto"], &["default"]),
    (&["proxy", "inverso"], &["reverse", "proxy"]),
    (&["proxy", "inversa"], &["reverse", "proxy"]),
    (&["seguir", "redirecciones"], &["follow", "redirects"]),
    (&["expresiones", "regulares"], &["regular", "expressions"]),
    (&["expresion", "regular"], &["regular", "expression"]),
];

/// A single contiguous excerpt for compact responses. Keep the introduction
/// unless another window covers more distinct query words.
pub fn excerpt(text: &str, query: &str, limit: usize) -> String {
    let text = text.trim();
    let Some((cut, _)) = text.char_indices().nth(limit) else {
        return text.to_owned();
    };
    let prefix = || format!("{}…", &text[..cut]);
    if limit < 32 || query.is_empty() {
        return prefix();
    }
    let folded = fold_basic(query);
    let terms: std::collections::HashSet<_> = folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| {
            (s.chars().count() >= 3 || (!s.is_empty() && s.chars().all(|c| c.is_ascii_digit())))
                && !crate::general_rank::is_stopword(s)
        })
        .take(32)
        .collect();
    if terms.is_empty() {
        return prefix();
    }
    // Scan a bounded prefix. Offsets refer to the unmodified source, even
    // when accented words are compared using their folded forms.
    let chars: Vec<_> = text.chars().take(4097).collect();
    let mut latest = std::collections::HashMap::new();
    let mut best = (0, 0);
    let mut index = 0;
    while index < chars.len() {
        let start = index;
        while index < chars.len() && chars[index].is_alphanumeric() {
            index += 1;
        }
        let end = index;
        index += 1;
        if start == end || end - start >= limit {
            continue;
        }
        let word = fold_basic(&chars[start..end].iter().collect::<String>());
        let Some(key) = terms.get(word.as_str()) else {
            continue;
        };
        // One position per distinct term. Repeated boilerplate must not
        // crowd the answer out of the end of the window.
        latest.insert(*key, start);
        latest.retain(|_, pos| end - *pos < limit);
        if latest.len() > best.0 {
            let first = *latest.values().min().unwrap();
            let offset = if end <= limit {
                0
            } else {
                first.saturating_sub(limit / 4).max(end - (limit - 1))
            };
            best = (latest.len(), offset);
        }
    }
    if best.1 == 0 {
        return prefix();
    }
    let start = best.1.min(chars.len().saturating_sub(limit - 1));
    let end = (start + limit - 1).min(chars.len());
    let mut out = String::from("…");
    out.extend(&chars[start..end]);
    if end < chars.len() || chars.len() == 4097 {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod excerpt_tests {
    use super::*;
    #[test]
    fn exact_contiguous_excerpt_preserves_unicode_and_budget() {
        let source = format!(
            "{}Árbol 🐾 número 713. {}",
            "árbol muy alto. ".repeat(24),
            "山".repeat(300)
        );
        let out = excerpt(&source, "arbol número 713", 180);
        assert!(out.contains("Árbol 🐾 número 713."));
        assert!(source.contains(out.trim_matches('…')));
        assert!(out.chars().count() <= 181);
        assert_eq!(
            excerpt(&source, "sin coincidencias", 180),
            excerpt(&source, "", 180)
        );
        assert_eq!(excerpt("  breve  ", "x", 300), "breve");
        assert_eq!(
            excerpt(&"a".repeat(500), &"a".repeat(500), 40),
            format!("{}…", "a".repeat(40))
        );
    }
}
