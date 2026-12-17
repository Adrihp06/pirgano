//! Offline checks against saved publisher indexes. Never fetch the indexes
//! from a test or infer the answer to a question from the guide's title.
use super::{index, rank, source};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use url::Url;

// Local filename, registry alias, query, expected path suffix, and section.
// Different sections in a single HTML manual can share the same URL.
const CASES: &[(&str, &str, &str, &str, &str)] = &[
    (
        "postgres",
        "postgresql",
        "PostgreSQL idle_in_transaction_session_timeout",
        "/runtime-config-client.html",
        "idle_in_transaction_session_timeout",
    ),
    (
        "gitlab",
        "gitlab",
        "GitLab CI/CD variables",
        "/ci/variables",
        "",
    ),
    (
        "maria",
        "mariadb",
        "MariaDB SHOW TABLES",
        "/show/show-tables.md",
        "",
    ),
    (
        "nginx",
        "nginx",
        "nginx ngx_http_proxy_module",
        "/http/ngx_http_proxy_module.html",
        "",
    ),
    (
        "curl",
        "curl",
        "curl --retry-max-time",
        "/manpage.html",
        "--retry-max-time",
    ),
    (
        "openssl",
        "openssl",
        "OpenSSL SSL_CTX_set_cipher_list",
        "/man3/SSL_CTX_set_cipher_list",
        "",
    ),
    ("sqlite", "sqlite", "SQLite VACUUM", "/lang_vacuum.html", ""),
    (
        "mcp",
        "mcp",
        "MCP pagination",
        "/server/utilities/pagination.md",
        "",
    ),
    (
        "react",
        "react",
        "React useCallback",
        "/reference/react/useCallback.md",
        "",
    ),
    (
        "rust",
        "rust",
        "Rust VecDeque",
        "/collections/struct.VecDeque.html",
        "",
    ),
    (
        "php",
        "php",
        "PHP array_change_key_case",
        "/function.array-change-key-case.php",
        "",
    ),
    (
        "numpy",
        "numpy",
        "NumPy broadcast_to",
        "/reference/generated/numpy.broadcast_to.html",
        "",
    ),
    (
        "vue",
        "vue",
        "Vue computed properties",
        "/guide/essentials/computed.md",
        "",
    ),
    (
        "pandas",
        "pandas",
        "pandas DataFrame.drop_duplicates",
        "/reference/api/pandas.DataFrame.drop_duplicates.html",
        "",
    ),
    (
        "redis",
        "redis",
        "Redis client-side caching",
        "/clients/client-side-caching/index.html.md",
        "",
    ),
];

#[test]
fn route_each_manual_to_its_own_publisher() {
    for &(_, alias, query, _, _) in CASES {
        assert_eq!(index(query), Some(source(alias).unwrap()), "{query}");
    }
}

#[test]
#[ignore = "set PIRGANO_TEST_MANUALS_DIR to a local snapshot of the 15 publisher indexes"]
fn saved_manuals() {
    let dir =
        PathBuf::from(std::env::var_os("PIRGANO_TEST_MANUALS_DIR").expect("missing local indexes"));
    let mut at_one = 0;
    let mut at_three = 0;
    let mut lost = Vec::new();
    for &(file, _, query, suffix, section) in CASES {
        let url = Url::parse(index(query).expect("unrouted question")).unwrap();
        let body =
            std::fs::read_to_string(dir.join(file)).unwrap_or_else(|e| panic!("{file}: {e}"));
        let hits = rank(&url, &body, query, 3);
        let position = hits
            .iter()
            .position(|hit| {
                let Ok(page) = Url::parse(&hit.url) else {
                    return false;
                };
                page.origin() == url.origin()
                    && page.path().trim_end_matches('/').ends_with(suffix)
                    && (section.is_empty() || hit.title.split_whitespace().next() == Some(section))
            })
            .map(|i| i + 1);
        at_one += usize::from(position == Some(1));
        at_three += usize::from(position.is_some());
        // The two missing entries in the original indexes still count as
        // misses. A future index can add them without weakening the other checks.
        if position.is_none() && !matches!(file, "maria" | "redis") {
            lost.push(file);
        }
        println!(
            "{file} sha256={:x} rank={position:?}",
            Sha256::digest(body.as_bytes())
        );
    }
    println!("manuals: n={} at_1={at_one} at_3={at_three}", CASES.len());
    assert!(
        lost.is_empty(),
        "missing previously retrieved documents: {lost:?}"
    );
}
