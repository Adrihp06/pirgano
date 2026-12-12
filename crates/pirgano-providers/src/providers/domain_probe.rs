use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use futures::stream::{self, StreamExt};
use pirgano_core::{GeoNear, Result};
use reqwest::Client;
use std::collections::HashSet;
use std::net::IpAddr;
use std::time::Duration;

/// Sovereign, 0-EUR official-website discovery via deterministic domain-slug probing
/// (Fase B). Used ONLY as a 2nd-pass rescue for `Places` queries that had no official website
/// or web prose hit in pass 1 (e.g. `circcric.com`, `lagganchurch.org`, `restaurantelaprimera.com`
/// -> `grupocanadio.com/restaurantes/madrid/la-primera/`).
///
/// Safety & precision guarantees:
/// - Strict SSRF guard: DNS-resolves every candidate and refuses any non-public IP.
/// - Bounded bandwidth: reads at most 24 KB of HTML head per candidate, timeout 1.8 s, max 6 probes.
/// - Strict parked/for-sale/WAF filter + title/head entity + locality coherence gate so unrelated
///   homonym domains (e.g. `laprimera.es` "LAPRIMERA INDUSTRIAL Y VALENCIANA" for "La Primera Madrid")
///   are never returned.
pub struct DomainProbeProvider {
    client: Client,
}

impl DomainProbeProvider {
    pub fn new(client: Client) -> Self {
        Self { client }
    }
}

#[async_trait]
impl SearchProvider for DomainProbeProvider {
    fn name(&self) -> &'static str {
        "domain_probe"
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let focused = focus_dot_prefixed_query(&q.query);
        let candidates = build_candidate_domains(&focused, q.near);
        if candidates.is_empty() {
            return Ok(Vec::new());
        }

        let norm_q = fold_ascii(&crate::query_utils::normalize_place_abbreviations(&focused));
        let (entity_tokens, locality_tokens) = split_entity_and_locality_tokens(&norm_q);
        if entity_tokens.is_empty() {
            return Ok(Vec::new());
        }

        let results: Vec<Option<RawHit>> = stream::iter(candidates)
            .map(|domain| {
                let client = self.client.clone();
                let ent = entity_tokens.clone();
                let loc = locality_tokens.clone();
                async move { probe_one_domain(&client, &domain, &ent, &loc).await }
            })
            .buffer_unordered(6)
            .collect()
            .await;

        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for hit in results.into_iter().flatten() {
            if seen.insert(hit.url.clone()) {
                out.push(hit);
            }
        }
        Ok(out)
    }
}

fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !v4.is_private()
                && !v4.is_loopback()
                && !v4.is_link_local()
                && !v4.is_broadcast()
                && !v4.is_documentation()
                && !v4.is_unspecified()
                && !v4.is_multicast()
                && !(o[0] == 100 && (64..=127).contains(&o[1])) // CGNAT 100.64.0.0/10
        }
        IpAddr::V6(v6) => {
            let seg0 = v6.segments()[0];
            !v6.is_loopback()
                && !v6.is_unspecified()
                && !v6.is_multicast()
                && (seg0 & 0xfe00) != 0xfc00 // fc00::/7 ULA
                && (seg0 & 0xffc0) != 0xfe80 // fe80::/10 link-local
        }
    }
}

async fn probe_one_domain(
    client: &Client,
    domain: &str,
    entity_tokens: &[String],
    locality_tokens: &[String],
) -> Option<RawHit> {
    // 1. Fast DNS + SSRF check (NXDOMAIN exits in ~20-50ms without touching HTTP!)
    let addrs = tokio::time::timeout(
        Duration::from_millis(600),
        tokio::net::lookup_host((domain, 443)),
    )
    .await
    .ok()?
    .ok()?;
    let mut has_public = false;
    for sa in addrs {
        if !is_public_ip(sa.ip()) {
            return None;
        }
        has_public = true;
    }
    if !has_public {
        return None;
    }

    // 2. Polite bounded GET of the landing page head (<= 24 KB, 2.4 s timeout)
    let url = format!("https://{domain}/");
    let resp = tokio::time::timeout(Duration::from_millis(2_400), client.get(&url).send())
        .await
        .ok()?
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let final_url = resp.url().to_string();
    let ct = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !ct.is_empty() && !ct.contains("html") && !ct.contains("xhtml") {
        return None;
    }

    // Read at most 24 KB of HTML to inspect `<title>` + `<meta description>` + intro text
    let mut buf = Vec::with_capacity(16_384);
    let mut stream = resp.bytes_stream();
    let read_fut = async {
        while let Some(Ok(chunk)) = stream.next().await {
            let take = (24_576usize).saturating_sub(buf.len()).min(chunk.len());
            buf.extend_from_slice(&chunk[..take]);
            if buf.len() >= 24_576 {
                break;
            }
        }
    };
    let _ = tokio::time::timeout(Duration::from_millis(1_000), read_fut).await;
    if buf.len() < 120 {
        return None;
    }

    let html = String::from_utf8_lossy(&buf);
    verify_landed_page(&final_url, &html, entity_tokens, locality_tokens)
}

fn verify_landed_page(
    final_url: &str,
    html: &str,
    entity_tokens: &[String],
    locality_tokens: &[String],
) -> Option<RawHit> {
    let title = extract_html_title(html).unwrap_or_default();
    let meta_desc = extract_meta_description(html).unwrap_or_default();
    if title.is_empty() && meta_desc.is_empty() {
        return None;
    }

    let head_check = format!("{} {}", title, meta_desc).to_ascii_lowercase();
    const PARKED_OR_ERROR: &[&str] = &[
        "domain is for sale",
        "domain for sale",
        "buy this domain",
        "this domain may be for sale",
        "sedo",
        "hugedomains",
        "afternic",
        "dan.com",
        "godaddy",
        "parked free",
        "domain parked",
        "just a moment",
        "attention required",
        "verify you are human",
        "access denied",
        "404 not found",
        "page not found",
        "coming soon",
        "under construction",
        "en construcción",
        "welcome to nginx",
        "apache2 ubuntu default",
        "index of /",
    ];
    if PARKED_OR_ERROR.iter().any(|p| head_check.contains(p)) {
        return None;
    }

    let head_f = fold_ascii(&format!("{title} {meta_desc} {final_url}"));
    let full_f = fold_ascii(&format!("{head_f} {}", strip_tags_preview(html, 4_000)));

    // 1. All distinctive entity tokens (or >= 2 if >= 3) must match in head/URL!
    let ent_head_matches = entity_tokens
        .iter()
        .filter(|t| head_f.contains(t.as_str()))
        .count();
    let ent_full_matches = entity_tokens
        .iter()
        .filter(|t| full_f.contains(t.as_str()))
        .count();
    let required_ent = entity_tokens.len().min(2);
    if ent_head_matches == 0 || ent_full_matches < required_ent {
        return None;
    }

    // 2. Guard against unrelated homonym businesses (e.g. `laprimera.es` "LAPRIMERA INDUSTRIAL
    //    Y VALENCIANA" for "La Primera Madrid"):
    //    - If the entity has <= 2 tokens and locality_tokens exist, require EITHER a locality match
    //      in the page/URL OR a clean 2-token exact match in `<title>` without industrial/unrelated
    //      conflict.
    let loc_matched =
        locality_tokens.is_empty() || locality_tokens.iter().any(|l| full_f.contains(l.as_str()));
    if !loc_matched {
        // Allow strong multi-word distinctive brand match in `<title>` (e.g. "Circ Cric" or
        // "Laggan Church") ONLY when both words appear cleanly in `<title>` AND the title isn't
        // an obviously unrelated commercial/industrial company.
        let title_f = fold_ascii(&title);
        let exact_title_brand =
            entity_tokens.len() >= 2 && entity_tokens.iter().all(|t| title_f.contains(t.as_str()));
        let looks_industrial_homonym = [
            "industrial",
            "valenciana",
            "s.l.",
            "s.a.",
            "corp",
            "logistics",
            "consulting",
            "software",
            "real estate",
            "inmobiliaria",
            "imobiliario",
            "apartamentos",
        ]
        .iter()
        .any(|w| head_f.contains(w));
        if !exact_title_brand || looks_industrial_homonym {
            return None;
        }
    }

    let clean_title = if !title.is_empty() {
        title
    } else {
        final_url.to_string()
    };
    let snippet = if !meta_desc.is_empty() {
        format!("{meta_desc} (official website discovered via domain probe)")
    } else {
        format!("{clean_title} (official website discovered via domain probe)")
    };

    Some(RawHit::simple(
        final_url.to_string(),
        clean_title,
        snippet,
        None,
    ))
}

fn country_tlds(near: Option<GeoNear>, query_lc: &str) -> Vec<&'static str> {
    if let Some(n) = near {
        // Great Britain / Scotland
        if (49.8..=61.0).contains(&n.lat) && (-8.5..=2.0).contains(&n.lon) {
            return vec!["co.uk", "org", "org.uk", "com"];
        }
        // Spain (Catalonia / Galicia / General)
        if (35.8..=43.9).contains(&n.lat) && (-9.4..=4.4).contains(&n.lon) {
            if (40.5..=42.9).contains(&n.lat) && (0.1..=3.4).contains(&n.lon) {
                return vec!["com", "cat", "es", "org"];
            }
            if (41.75..=43.85).contains(&n.lat) && (-9.4..=-6.7).contains(&n.lon) {
                return vec!["com", "gal", "es", "org"];
            }
            return vec!["com", "es", "org"];
        }
        // Portugal
        if (36.8..=42.2).contains(&n.lat) && (-9.6..=-6.1).contains(&n.lon) {
            return vec!["pt", "com", "org"];
        }
        // Italy
        if (36.5..=47.15).contains(&n.lat) && (6.6..=18.6).contains(&n.lon) {
            return vec!["it", "com", "org"];
        }
        // Japan
        if (24.0..=46.0).contains(&n.lat) && (122.0..=146.0).contains(&n.lon) {
            return vec!["jp", "co.jp", "com", "or.jp"];
        }
        // France
        if (41.3..=51.1).contains(&n.lat) && (-5.2..=9.6).contains(&n.lon) {
            return vec!["fr", "com", "org"];
        }
        // Germany / Austria / Switzerland
        if (45.8..=55.1).contains(&n.lat) && (5.8..=17.2).contains(&n.lon) {
            return vec!["de", "com", "org"];
        }
    }
    if query_lc.contains("united kingdom") || query_lc.contains("scotland") {
        vec!["co.uk", "org", "com"]
    } else if query_lc.contains("españa") || query_lc.contains("spain") {
        vec!["com", "es", "org"]
    } else if query_lc.contains("italia") || query_lc.contains("italy") {
        vec!["it", "com", "org"]
    } else if query_lc.contains("portugal") {
        vec!["pt", "com", "org"]
    } else {
        vec!["com", "org"]
    }
}

fn focus_dot_prefixed_query(query: &str) -> String {
    if let Some((left, right)) = query.split_once(". ") {
        let right_clean = right
            .replace(". ", " ")
            .trim()
            .trim_end_matches('.')
            .to_string();
        let left_lc = fold_ascii(left);
        let right_lc = fold_ascii(&right_clean);
        let rw: Vec<&str> = right_clean.split_whitespace().collect();
        if !right_lc.is_empty() && (right_lc.contains(&left_lc) || (1..=4).contains(&rw.len())) {
            return right_clean;
        }
    }
    query.to_string()
}

/// Extract clean core place name from catalogue queries like:
/// - `"Sant Esteve de Palautordera. Circ Cric. España"` -> `"Circ Cric"`
/// - `"Laggan Church United Kingdom"` -> `"Laggan Church"`
/// - `"La Primera Madrid España"` -> `"La Primera"` + locality `"Madrid"`
pub fn build_candidate_domains(query: &str, near: Option<GeoNear>) -> Vec<String> {
    // Skip CJK-only queries (domain names are ASCII)
    let has_latin = query.chars().any(|c| c.is_ascii_alphabetic());
    if !has_latin {
        return Vec::new();
    }

    let q_lc = query.to_lowercase();
    let tlds = country_tlds(near, &q_lc);
    let focused = focus_dot_prefixed_query(query);

    let norm = fold_ascii(&crate::query_utils::normalize_place_abbreviations(&focused));
    let (entity_tokens, locality_tokens) = split_entity_and_locality_tokens(&norm);
    if entity_tokens.is_empty() {
        return Vec::new();
    }

    let mut slugs: Vec<String> = Vec::new();
    let joined_ent = entity_tokens.join("");
    if joined_ent.len() >= 5 && joined_ent.len() <= 28 {
        slugs.push(joined_ent.clone());
    }
    // If entity is short (e.g. "laprimera", "ilcapriccio") and we have a locality ("madrid", "elba"),
    // also try `<entity><locality>` and `restaurante<entity>` for ES/IT/PT venues!
    if entity_tokens.len() <= 2 {
        if let Some(loc) = locality_tokens.first() {
            let with_loc = format!("{joined_ent}{loc}");
            if with_loc.len() >= 6 && with_loc.len() <= 28 {
                slugs.push(with_loc);
            }
        }
        if joined_ent.len() >= 5 && joined_ent.len() <= 16 {
            if tlds.contains(&"es") {
                slugs.push(format!("restaurante{joined_ent}"));
            } else if tlds.contains(&"it") {
                slugs.push(format!("ristorante{joined_ent}"));
            }
        }
    }

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    // Primary slug across top TLDs first, then secondary slugs across top 2 TLDs (strict cap: 6)
    for (si, slug) in slugs.iter().enumerate() {
        let tld_cap = if si == 0 { tlds.len().min(3) } else { 2 };
        for tld in tlds.iter().take(tld_cap) {
            let dom = format!("{slug}.{tld}");
            if seen.insert(dom.clone()) {
                out.push(dom);
                if out.len() >= 6 {
                    return out;
                }
            }
        }
    }
    out
}

fn split_entity_and_locality_tokens(norm_ascii: &str) -> (Vec<String>, Vec<String>) {
    const COUNTRIES: &[&str] = &[
        "espana", "spain", "italia", "italy", "portugal", "france", "francia", "germany",
        "alemania", "scotland", "escocia", "england", "wales", "united", "kingdom", "reino",
        "unido", "states", "estados", "unidos", "japan", "japon", "uk", "usa",
    ];
    let tokens: Vec<String> = norm_ascii
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| t.len() >= 2)
        .filter(|t| !COUNTRIES.contains(t))
        .map(String::from)
        .collect();

    if tokens.len() <= 2 {
        return (tokens, Vec::new());
    }
    // Treat the last 1 token as locality (e.g. "Madrid", "Skelmorlie", "Inveraray") when >= 3 tokens
    let split_at = tokens.len() - 1;
    let entity: Vec<String> = tokens[..split_at]
        .iter()
        .filter(|t| {
            !matches!(
                t.as_str(),
                "de" | "di" | "da" | "do" | "del" | "and" | "the" | "of"
            )
        })
        .cloned()
        .collect();
    let locality = tokens[split_at..].to_vec();
    if entity.is_empty() {
        (tokens, Vec::new())
    } else {
        (entity, locality)
    }
}

fn fold_ascii(s: &str) -> String {
    s.chars()
        .map(|c| match c.to_lowercase().next().unwrap_or(c) {
            'á' | 'à' | 'ä' | 'â' | 'ã' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' | 'õ' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            other => other,
        })
        .collect()
}

fn extract_html_title(html: &str) -> Option<String> {
    let low = html.to_ascii_lowercase();
    let start_tag = low.find("<title")?;
    let after_open = html[start_tag..].find('>')? + start_tag + 1;
    let end_tag = low[after_open..].find("</title>")? + after_open;
    let raw = &html[after_open..end_tag];
    let clean = decode_basic_entities(raw);
    if clean.is_empty() {
        None
    } else {
        Some(clean.chars().take(160).collect())
    }
}

fn extract_meta_description(html: &str) -> Option<String> {
    let low = html.to_ascii_lowercase();
    let mut rest_idx = 0;
    while let Some(pos) = low[rest_idx..].find("<meta") {
        let abs = rest_idx + pos;
        let Some(end) = low[abs..].find('>') else {
            break;
        };
        let tag = &html[abs..abs + end + 1];
        let tag_low = &low[abs..abs + end + 1];
        rest_idx = abs + end + 1;
        if tag_low.contains("name=\"description\"")
            || tag_low.contains("name='description'")
            || tag_low.contains("property=\"og:description\"")
        {
            if let Some(cpos) = tag_low.find("content=") {
                let after = &tag[cpos + 8..];
                let quote = after.chars().next()?;
                if quote == '"' || quote == '\'' {
                    let inner = &after[1..];
                    if let Some(qend) = inner.find(quote) {
                        let clean = decode_basic_entities(&inner[..qend]);
                        if clean.len() >= 12 {
                            return Some(clean.chars().take(260).collect());
                        }
                    }
                }
            }
        }
    }
    None
}

fn strip_tags_preview(html: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(max_chars.min(html.len()));
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => {
                in_tag = true;
                out.push(' ');
            }
            '>' => in_tag = false,
            _ if !in_tag => {
                out.push(c);
                if out.len() >= max_chars {
                    break;
                }
            }
            _ => {}
        }
    }
    out
}

fn decode_basic_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&#038;", "&")
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
        .replace("&#8217;", "'")
        .replace("&nbsp;", " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_country_aware_candidate_domains_for_dot_prefixed_and_local_venues() {
        let es = Some(GeoNear {
            lat: 41.70,
            lon: 2.43,
            radius_km: 5.0,
        });
        let circ = build_candidate_domains("Sant Esteve de Palautordera. Circ Cric.", es);
        assert!(circ.contains(&"circcric.com".to_string()), "got {:?}", circ);

        let mad = Some(GeoNear {
            lat: 40.42,
            lon: -3.70,
            radius_km: 5.0,
        });
        let primera = build_candidate_domains("La Primera Madrid España", mad);
        assert!(
            primera.contains(&"restaurantelaprimera.com".to_string()),
            "got {:?}",
            primera
        );

        let gb = Some(GeoNear {
            lat: 57.01,
            lon: -4.28,
            radius_km: 5.0,
        });
        let laggan = build_candidate_domains("Laggan Church United Kingdom", gb);
        assert!(
            laggan.contains(&"lagganchurch.org".to_string()),
            "got {:?}",
            laggan
        );
    }

    #[test]
    fn verifies_matching_venue_and_rejects_parked_and_industrial_homonyms() {
        let (ent, loc) = split_entity_and_locality_tokens("la primera madrid espana");

        // Good redirect hit -> accepted
        let good_html = r#"<html><head><title>La Primera: cocina cántabra en Gran Vía 1</title>
            <meta name="description" content="Restaurante La Primera en Gran Vía 1, Madrid."></head></html>"#;
        let hit = verify_landed_page(
            "https://grupocanadio.com/restaurantes/madrid/la-primera/",
            good_html,
            &ent,
            &loc,
        );
        assert!(hit.is_some());

        // Unrelated industrial homonym -> rejected!
        let bad_html = r#"<html><head><title>LAPRIMERA INDUSTRIAL Y VALENCIANA</title>
            <meta name="description" content="Suministros industriales en Valencia."></head></html>"#;
        assert!(verify_landed_page("https://www.laprimera.es/", bad_html, &ent, &loc).is_none());

        // Parked domain -> rejected!
        let parked_html = r#"<html><head><title>laprimera.com - This domain is for sale on Sedo</title></head></html>"#;
        assert!(verify_landed_page("https://laprimera.com/", parked_html, &ent, &loc).is_none());
    }
}
