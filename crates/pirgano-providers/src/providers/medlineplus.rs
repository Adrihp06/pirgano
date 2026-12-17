use super::budget::RequestBudget;
use crate::providers::{ProviderQuery, RawHit, SearchProvider};
use async_trait::async_trait;
use governor::Quota;
use pirgano_core::{PirganoError, Result};
use pirgano_fetch::CacheStore;
use quick_xml::Reader;
use quick_xml::events::Event;
use reqwest::Client;
use sha2::{Digest, Sha256};
use std::num::NonZeroU32;
use std::sync::OnceLock;
use std::time::Duration;
use url::Url;

const PROVIDER: &str = "medlineplus";
const ENDPOINT: &str = "https://wsearch.nlm.nih.gov/ws/query";
const TOOL: &str = "pirgano";
const ENGLISH_DB: &str = "healthTopics";
const SPANISH_DB: &str = "healthTopicsSpanish";
const ATTRIBUTION: &str = "MedlinePlus.gov";
const MAX_RESULTS: usize = 8;
const MAX_RESPONSE_BYTES: usize = 512 * 1024;
const MAX_QUERY_CHARS: usize = 256;
const SNIPPET_CHARS: usize = 300;
const POSITIVE_CACHE_TTL_SECS: u64 = 12 * 60 * 60;
const REQUEST_INTERVAL_MS: u64 = 750;

fn budget() -> &'static RequestBudget {
    static BUDGET: OnceLock<RequestBudget> = OnceLock::new();
    BUDGET.get_or_init(|| {
        let quota = Quota::with_period(Duration::from_millis(REQUEST_INTERVAL_MS))
            .expect("nonzero interval")
            .allow_burst(NonZeroU32::MIN);
        RequestBudget::with_quota(PROVIDER, quota)
    })
}

pub struct MedlinePlus {
    client: Client,
    cache: CacheStore,
}

impl MedlinePlus {
    pub fn new(client: Client, cache: CacheStore) -> Self {
        Self { client, cache }
    }
}

fn provider_error(message: impl Into<String>) -> PirganoError {
    PirganoError::Provider {
        provider: PROVIDER.into(),
        message: message.into(),
    }
}

fn db_for_lang(lang: &str) -> Option<&'static str> {
    let base = lang.trim().split(['-', '_']).next().unwrap_or("");
    if base.eq_ignore_ascii_case("en") {
        Some(ENGLISH_DB)
    } else if base.eq_ignore_ascii_case("es") {
        Some(SPANISH_DB)
    } else {
        None
    }
}

fn api_term(query: &str) -> Option<String> {
    let mut out = String::new();
    for ch in query.chars() {
        if ch.is_whitespace() || ch.is_control() {
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
        } else {
            out.push(ch);
        }
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        return None;
    }
    let capped: String = trimmed.chars().take(MAX_QUERY_CHARS).collect();
    let capped = capped.trim_end();
    (!capped.is_empty()).then(|| capped.to_string())
}

fn request_params(term: &str, db: &str, retmax: usize) -> Vec<(&'static str, String)> {
    vec![
        ("db", db.to_string()),
        ("term", term.to_string()),
        ("tool", TOOL.to_string()),
        ("retmax", retmax.to_string()),
        ("rettype", "brief".to_string()),
    ]
}

fn cache_key(db: &str, retmax: usize, term: &str) -> String {
    let digest = Sha256::digest(term.as_bytes());
    format!("medlineplus:v1:{db}:{retmax}:{}", hex::encode(digest))
}

async fn load_cached(cache: &CacheStore, key: &str) -> Option<Vec<RawHit>> {
    let raw = cache.get_kv(key).await?;
    let hits: Vec<RawHit> = serde_json::from_str(&raw).ok()?;
    let hits: Vec<RawHit> = hits
        .into_iter()
        .filter(|hit| {
            validated_url(&hit.url).is_some()
                && hit.title.contains(ATTRIBUTION)
                && !hit.snippet.trim().is_empty()
        })
        .take(MAX_RESULTS)
        .collect();
    (!hits.is_empty()).then_some(hits)
}

async fn save_positive(cache: &CacheStore, key: &str, hits: &[RawHit]) {
    if hits.is_empty() {
        return;
    }
    if let Ok(json) = serde_json::to_string(hits) {
        cache.put_kv(key, &json, POSITIVE_CACHE_TTL_SECS).await;
    }
}

fn validated_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 {
        return None;
    }
    let parsed = Url::parse(trimmed).ok()?;
    if parsed.scheme() != "https"
        || parsed.host_str() != Some("medlineplus.gov")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
    {
        return None;
    }
    Some(parsed.to_string())
}

// The service embeds escaped markup. Inline highlighting can be part
// of one word, and may be immediately followed by punctuation.
fn clean_text(raw: &str) -> String {
    let doc = pirgano_fetch::extract::visible_dom(raw);
    let mut text = String::new();
    for node in doc.root_element().descendants() {
        if let Some(part) = node.value().as_text() {
            text.push_str(part);
        } else if node
            .value()
            .as_element()
            .is_some_and(|el| matches!(el.name(), "br" | "li" | "p" | "div" | "h1" | "h2" | "h3"))
        {
            text.push(' ');
        }
    }
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn map_document(
    url_raw: &str,
    title_raw: &str,
    snippet_raw: &str,
    summary_raw: &str,
    query: &str,
) -> Option<RawHit> {
    let url = validated_url(url_raw)?;
    let title = clean_text(title_raw);
    if title.is_empty() {
        return None;
    }
    let source = if snippet_raw.trim().is_empty() {
        summary_raw
    } else {
        snippet_raw
    };
    let text = clean_text(source);
    if text.is_empty() {
        return None;
    }
    let title_core: String = title.chars().take(180).collect();
    let title = if title.chars().count() > 180 {
        format!("{title_core}… — {ATTRIBUTION}")
    } else {
        format!("{title} — {ATTRIBUTION}")
    };
    let snippet = crate::excerpt(&text, query, SNIPPET_CHARS);
    Some(RawHit::simple(url, title, snippet, None))
}

fn parse_medlineplus_xml(xml: &str, query: &str, limit: usize) -> Result<Vec<RawHit>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut depth = 0usize;
    let mut out = Vec::new();
    let mut seen_element = false;
    let mut in_document = false;
    let mut in_content = false;
    let mut url = String::new();
    let mut title = String::new();
    let mut snippet = String::new();
    let mut summary = String::new();
    let mut content_name = String::new();
    let mut content_text = String::new();
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                if (depth == 0 && seen_element) || depth >= 32 {
                    return Err(provider_error("invalid XML nesting"));
                }
                depth += 1;
                let tag = String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
                if !seen_element {
                    seen_element = true;
                    if tag != "nlmsearchresult" {
                        return Err(provider_error("unexpected XML root"));
                    }
                }
                if tag == "document" {
                    in_document = true;
                    in_content = false;
                    url.clear();
                    title.clear();
                    snippet.clear();
                    summary.clear();
                    content_name.clear();
                    content_text.clear();
                    for attr in e.attributes().flatten() {
                        if attr.key.as_ref() == b"url" {
                            if let Ok(value) = attr.unescape_value() {
                                url = value.into_owned();
                            }
                        }
                    }
                } else if in_document && tag == "content" {
                    in_content = true;
                    content_name.clear();
                    content_text.clear();
                    for attr in e.attributes().flatten() {
                        if attr.key.as_ref() == b"name" {
                            if let Ok(value) = attr.unescape_value() {
                                content_name = value.into_owned();
                            }
                        }
                    }
                }
            }
            Ok(Event::Empty(e)) => {
                if depth == 0 && seen_element {
                    return Err(provider_error("duplicate XML root"));
                }
                let tag = String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
                if !seen_element {
                    seen_element = true;
                    if tag != "nlmsearchresult" {
                        return Err(provider_error("unexpected XML root"));
                    }
                }
            }
            Ok(Event::Text(e)) => {
                if in_document && in_content {
                    if let Ok(text) = e.unescape() {
                        content_text.push_str(&text);
                    }
                }
            }
            Ok(Event::CData(e)) => {
                if in_document && in_content {
                    content_text.push_str(&String::from_utf8_lossy(e.as_ref()));
                }
            }
            Ok(Event::End(e)) => {
                depth = depth
                    .checked_sub(1)
                    .ok_or_else(|| provider_error("invalid XML"))?;
                let tag = String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
                if tag == "content" && in_document && in_content {
                    let value = content_text.trim();
                    match content_name.to_ascii_lowercase().as_str() {
                        "title" if title.is_empty() => title = value.to_string(),
                        "fullsummary" if summary.is_empty() => summary = value.to_string(),
                        "snippet" if snippet.is_empty() => snippet = value.to_string(),
                        _ => {}
                    }
                    in_content = false;
                    content_name.clear();
                    content_text.clear();
                } else if tag == "document" && in_document {
                    in_document = false;
                    in_content = false;
                    if out.len() < limit
                        && let Some(hit) = map_document(&url, &title, &snippet, &summary, query)
                    {
                        out.push(hit);
                    }
                    url.clear();
                    title.clear();
                    snippet.clear();
                    summary.clear();
                }
            }
            Ok(Event::DocType(_)) => return Err(provider_error("unexpected XML doctype")),
            Ok(Event::Eof) => break,
            Err(_) => return Err(provider_error("invalid XML response")),
            _ => {}
        }
        buf.clear();
    }
    if !seen_element || depth != 0 {
        return Err(provider_error("invalid XML response"));
    }
    Ok(out)
}

#[async_trait]
impl SearchProvider for MedlinePlus {
    fn name(&self) -> &'static str {
        PROVIDER
    }

    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let Some(db) = query_database(&q.query, &q.lang, q.lang_explicit) else {
            return Ok(Vec::new());
        };
        let Some(term) = api_term(&q.query) else {
            return Ok(Vec::new());
        };
        let retmax = q.limit.clamp(1, MAX_RESULTS);
        let key = cache_key(db, retmax, &term);
        if let Some(hits) = load_cached(&self.cache, &key).await {
            return Ok(hits);
        }
        let params = request_params(&term, db, retmax);
        let request = self
            .client
            .get(ENDPOINT)
            .query(&params)
            .timeout(Duration::from_secs(2));
        let resp = budget().send(request, false).await?;
        let body = budget().body(resp, MAX_RESPONSE_BYTES).await?;
        let xml = std::str::from_utf8(&body).map_err(|_| provider_error("invalid XML response"))?;
        let hits = parse_medlineplus_xml(xml, &term, retmax)?;
        if !hits.is_empty() {
            save_positive(&self.cache, &key, &hits).await;
        }
        Ok(hits)
    }
}

const EN_HEALTH_WORDS: &[&str] = &[
    "acne",
    "addiction",
    "adhd",
    "allergies",
    "allergy",
    "alzheimer",
    "alzheimers",
    "anemia",
    "anxiety",
    "arthritis",
    "asthma",
    "autism",
    "biopsy",
    "cancer",
    "cholesterol",
    "clinic",
    "clinical",
    "colitis",
    "concussion",
    "constipation",
    "contraception",
    "covid",
    "dementia",
    "dental",
    "depression",
    "dermatitis",
    "diabetes",
    "diarrhea",
    "diet",
    "disease",
    "diseases",
    "disorder",
    "disorders",
    "dizziness",
    "dosage",
    "drug",
    "drugs",
    "eczema",
    "epilepsy",
    "exercise",
    "fatigue",
    "fever",
    "fitness",
    "flu",
    "fracture",
    "glaucoma",
    "headache",
    "health",
    "healthcare",
    "healthy",
    "hepatitis",
    "hiv",
    "hormone",
    "hospital",
    "hypertension",
    "immune",
    "immunity",
    "infection",
    "infections",
    "infertility",
    "inflammation",
    "injury",
    "insomnia",
    "kidney",
    "medical",
    "medication",
    "medications",
    "medicine",
    "medicines",
    "medlineplus",
    "menopause",
    "migraine",
    "nausea",
    "nutrition",
    "obesity",
    "osteoporosis",
    "overweight",
    "pain",
    "pediatric",
    "pharmacy",
    "pneumonia",
    "pregnancy",
    "pregnant",
    "prenatal",
    "prescription",
    "prostate",
    "psoriasis",
    "puberty",
    "rash",
    "rehabilitation",
    "seizure",
    "seizures",
    "smoking",
    "stroke",
    "suicide",
    "surgery",
    "symptom",
    "symptoms",
    "therapy",
    "thyroid",
    "transplant",
    "vaccination",
    "vaccine",
    "vaccines",
    "vitamin",
    "vitamins",
    "vomiting",
    "wellness",
    "withdrawal",
    "wound",
];

const ES_HEALTH_WORDS: &[&str] = &[
    "acne",
    "alergia",
    "alergias",
    "alzheimer",
    "anemia",
    "ansiedad",
    "anticoncepcion",
    "anticonceptivo",
    "anticonceptivos",
    "artritis",
    "asma",
    "autismo",
    "autoinmune",
    "bienestar",
    "biopsia",
    "cancer",
    "catarata",
    "cirugia",
    "clinica",
    "colesterol",
    "colitis",
    "conmocion",
    "constipacion",
    "contagio",
    "contracepcion",
    "convulsion",
    "covid",
    "demencia",
    "dental",
    "depresion",
    "dermatitis",
    "derrame",
    "deshidratacion",
    "desmayo",
    "diagnostico",
    "diabetes",
    "diarrea",
    "dieta",
    "dolor",
    "embarazada",
    "embarazo",
    "enfermedad",
    "enfermedades",
    "ejercicio",
    "epilepsia",
    "estrenimiento",
    "estres",
    "farmacia",
    "fatiga",
    "fiebre",
    "fibromialgia",
    "fisioterapia",
    "fractura",
    "genetico",
    "geriatria",
    "glaucoma",
    "gripe",
    "hidratacion",
    "higado",
    "hipertension",
    "hormona",
    "hospital",
    "infeccion",
    "infecciones",
    "infertilidad",
    "inflamacion",
    "inmune",
    "insomnio",
    "jaqueca",
    "lactancia",
    "mamografia",
    "mareo",
    "medica",
    "medicamento",
    "medicamentos",
    "medicina",
    "medicinas",
    "medico",
    "medlineplus",
    "menopausia",
    "migrana",
    "nausea",
    "nutricion",
    "obesidad",
    "osteoporosis",
    "papanicolaou",
    "parto",
    "pediatria",
    "prenatal",
    "prostata",
    "psoriasis",
    "pubertad",
    "pulmon",
    "rehabilitacion",
    "rinon",
    "salud",
    "saludable",
    "sangrado",
    "sintoma",
    "sintomas",
    "sobrepeso",
    "suicidio",
    "terapia",
    "tiroides",
    "tos",
    "trastorno",
    "trastornos",
    "vacuna",
    "vacunacion",
    "vacunas",
    "vih",
    "vitamina",
    "vitaminas",
    "vomito",
];

const EN_HEALTH_PHRASES: &[&str] = &[
    "allergy symptoms",
    "asthma attack",
    "back pain",
    "birth control",
    "blood pressure",
    "blood sugar",
    "blood test",
    "chest pain",
    "child health",
    "clinical trial",
    "cold medicine",
    "cold symptoms",
    "common cold",
    "eating disorder",
    "family planning",
    "flu symptoms",
    "food allergies",
    "food allergy",
    "health topic",
    "healthy diet",
    "healthy eating",
    "heart attack",
    "heart disease",
    "heart health",
    "immune system",
    "medical advice",
    "medical research",
    "mental health",
    "oral health",
    "pain relief",
    "physical activity",
    "prenatal care",
    "quit smoking",
    "sexual health",
    "side effects",
    "sleep apnea",
    "sleep better",
    "sleep disorder",
    "sore throat",
    "stop smoking",
    "substance abuse",
    "symptom checker",
    "vitamin b12",
    "vitamin c",
    "vitamin d",
    "weight gain",
    "weight loss",
];

const ES_HEALTH_PHRASES: &[&str] = &[
    "abuso de sustancias",
    "actividad fisica",
    "alergia alimentaria",
    "alimentacion saludable",
    "apnea del sueno",
    "ataque al corazon",
    "ataque de panico",
    "azucar alta",
    "azucar en la sangre",
    "azucar en sangre",
    "bajar de peso",
    "colonoscopia",
    "consejo medico",
    "control de peso",
    "control prenatal",
    "dejar de fumar",
    "dolor de cabeza",
    "dolor de espalda",
    "dolor de garganta",
    "dolor de muelas",
    "dolor de pecho",
    "efectos secundarios",
    "enfermedad de transmision sexual",
    "enfermedad del corazon",
    "ensayo clinico",
    "intoxicacion alimentaria",
    "nivel de azucar",
    "perdida de peso",
    "peso saludable",
    "presion alta",
    "presion arterial",
    "presion sanguinea",
    "problemas del corazon",
    "resfriado comun",
    "salud bucal",
    "salud del corazon",
    "salud infantil",
    "salud mental",
    "salud sexual",
    "sintomas de gripe",
    "sistema inmune",
    "sistema inmunitario",
    "trastorno alimentario",
    "trastorno del sueno",
    "vitamina b12",
    "vitamina c",
    "vitamina d",
];

fn query_database(query: &str, lang: &str, explicit: bool) -> Option<&'static str> {
    let db = db_for_lang(lang)?;
    if explicit {
        return Some(db);
    }
    // A batch can contain both languages. Choose once per query, honoring
    // an explicit language or falling back to the batch language on ties.
    match language_signals(query) {
        (true, false) => Some(ENGLISH_DB),
        (false, true) => Some(SPANISH_DB),
        _ => Some(db),
    }
}

pub(crate) fn relevant(query: &str) -> bool {
    let (en, es) = language_signals(query);
    en || es
}

fn language_signals(query: &str) -> (bool, bool) {
    let folded = crate::engine::fold_basic(query);
    let words: Vec<&str> = folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    if words.is_empty() {
        return (false, false);
    }
    let padded = format!(" {} ", words.join(" "));
    let matches = |terms: &[&str], phrases: &[&str]| {
        words.iter().any(|w| terms.contains(w))
            || phrases
                .iter()
                .any(|phrase| padded.contains(&format!(" {phrase} ")))
    };
    (
        matches(EN_HEALTH_WORDS, EN_HEALTH_PHRASES),
        matches(ES_HEALTH_WORDS, ES_HEALTH_PHRASES),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use pirgano_core::{Freshness, SearchCategory};

    const SAMPLE_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<nlmSearchResult>
  <term>actividad fisica</term>
  <file>viv_test</file>
  <server>test</server>
  <count>4</count>
  <retstart>0</retstart>
  <retmax>4</retmax>
  <list num="4" start="0" per="4">
    <document rank="0" url="https://medlineplus.gov/spanish/benefitsofexercise.html">
      <content name="title">Beneficios del ejercicio</content>
      <content name="organizationName">Biblioteca Nacional de Medicina</content>
      <content name="altTitle">&lt;span class="qt0"&gt;Actividad&lt;/span&gt; Física</content>
      <content name="FullSummary">&lt;p&gt;Lo hemos oído muchas veces: el &lt;span class="qt0"&gt;ejercicio&lt;/span&gt; regular es bueno para la salud.&lt;/p&gt;</content>
      <content name="snippet">Lo hemos oído muchas veces: el &lt;span class="qt0"&gt;ejercicio&lt;/span&gt; regular es bueno para la salud y puede ayudarle a manejar su peso. &amp; más</content>
    </document>
    <document rank="1" url="https://medlineplus.gov/spanish/weightcontrol.html">
      <content name="title">Control de peso</content>
      <content name="FullSummary">&lt;p&gt;Si está luchando con su &lt;b&gt;peso&lt;/b&gt;, no está solo.&lt;/p&gt;</content>
    </document>
    <document rank="2" url="http://medlineplus.gov/spanish/insecure.html">
      <content name="title">Insecure</content>
      <content name="snippet">Should not be used.</content>
    </document>
    <document rank="3" url="https://medlineplus.gov.evil.example/spanish/evil.html">
      <content name="title">Evil</content>
      <content name="snippet">Should not be used.</content>
    </document>
  </list>
</nlmSearchResult>"#;

    fn query(text: &str, lang: &str, limit: usize) -> ProviderQuery {
        ProviderQuery {
            query: text.into(),
            lang: lang.into(),
            lang_explicit: true,
            freshness: Freshness::Any,
            category: SearchCategory::Auto,
            near: None,
            limit,
            deadline: None,
        }
    }

    #[test]
    fn maps_medlineplus_xml_with_faithful_attributed_snippets() {
        let hits = parse_medlineplus_xml(SAMPLE_XML, "ejercicio", 8).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(
            hits[0].url,
            "https://medlineplus.gov/spanish/benefitsofexercise.html"
        );
        assert_eq!(hits[0].title, "Beneficios del ejercicio — MedlinePlus.gov");
        assert!(
            hits[0].snippet.contains(
                "Lo hemos oído muchas veces: el ejercicio regular es bueno para la salud"
            )
        );
        assert!(hits[0].snippet.contains("& más"));
        assert!(!hits[0].snippet.contains("<span"));
        assert!(!hits[0].snippet.contains("qt0"));
        assert_eq!(
            hits[1].url,
            "https://medlineplus.gov/spanish/weightcontrol.html"
        );
        assert_eq!(hits[1].title, "Control de peso — MedlinePlus.gov");
        assert_eq!(
            hits[1].snippet,
            "Si está luchando con su peso, no está solo."
        );
        assert!(hits.iter().all(|hit| hit.title.contains("MedlinePlus.gov")));
        assert!(hits.iter().all(|hit| hit.published_at.is_none()));
    }

    #[test]
    fn respects_limit_and_rejects_bad_roots_or_malformed_xml() {
        let hits = parse_medlineplus_xml(SAMPLE_XML, "ejercicio", 1).unwrap();
        assert_eq!(hits.len(), 1);
        assert!(parse_medlineplus_xml("<notNlm/>", "x", 5).is_err());
        assert!(
            parse_medlineplus_xml("<nlmSearchResult><list></wrong></nlmSearchResult>", "x", 5)
                .is_err()
        );
        assert!(parse_medlineplus_xml("   ", "x", 5).is_err());
        assert!(parse_medlineplus_xml("<nlmSearchResult><list>", "x", 1).is_err());
        assert!(parse_medlineplus_xml("<nlmSearchResult/><bad/>", "x", 1).is_err());
        assert!(parse_medlineplus_xml(&format!("{SAMPLE_XML}<bad/>"), "x", 1).is_err());
    }

    #[test]
    fn validates_only_https_medlineplus_gov_urls() {
        assert_eq!(
            validated_url(" https://medlineplus.gov/spanish/foo.html ").as_deref(),
            Some("https://medlineplus.gov/spanish/foo.html")
        );
        for bad in [
            "http://medlineplus.gov/spanish/foo.html",
            "https://medlineplus.gov.evil.example/spanish/foo.html",
            "https://evil.example/medlineplus.gov/foo.html",
            "https://www.medlineplus.gov/spanish/foo.html",
            "https://user@medlineplus.gov/spanish/foo.html",
            "https://medlineplus.gov:8443/spanish/foo.html",
            "javascript:alert(1)",
            "",
        ] {
            assert!(validated_url(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn strips_html_tags_and_decodes_entities() {
        assert_eq!(
            clean_text("<p>Di<span>ab</span>etes, hoy.</p><p>Más.</p>"),
            "Diabetes, hoy. Más."
        );
        assert_eq!(
            clean_text("<p>Uno &amp; <b>dos</b>&nbsp;tres &#39;ok&#39;</p>"),
            "Uno & dos tres 'ok'"
        );
    }

    #[test]
    fn relevant_matches_english_and_spanish_health_queries() {
        for q in [
            "blood pressure medication",
            "symptoms of flu",
            "healthy eating",
            "actividad fisica",
            "síntomas de diabetes",
            "vacuna contra la gripe",
            "Beneficios del ejercicio",
        ] {
            assert!(relevant(q), "{q}");
        }
        for q in [
            "Berlin Wall history",
            "rust hashmap",
            "Camino de Santiago",
            "best hiking trails",
            "flights to Tokyo",
        ] {
            assert!(!relevant(q), "{q}");
        }
    }

    #[test]
    fn request_shape_language_and_limits_are_explicit() {
        assert_eq!(db_for_lang("en"), Some("healthTopics"));
        assert_eq!(db_for_lang("en-US"), Some("healthTopics"));
        assert_eq!(db_for_lang("es"), Some("healthTopicsSpanish"));
        assert_eq!(db_for_lang("es-ES"), Some("healthTopicsSpanish"));
        assert_eq!(db_for_lang("fr"), None);
        assert_eq!(db_for_lang(""), None);
        assert_eq!(
            query_database("dolor de cabeza", "en", false),
            Some(SPANISH_DB)
        );
        assert_eq!(
            query_database("dolor de cabeza", "en", true),
            Some(ENGLISH_DB)
        );
        assert_eq!(query_database("headache", "es", false), Some(ENGLISH_DB));
        assert_eq!(query_database("diabetes", "fr", false), None);

        let term = api_term("  diabetes \n\t treatment  ").unwrap();
        assert_eq!(term, "diabetes treatment");
        assert!(api_term(" \n\t ").is_none());
        let long = "a ".repeat(MAX_QUERY_CHARS + 50);
        assert!(api_term(&long).unwrap().chars().count() <= MAX_QUERY_CHARS);

        let params = request_params(&term, "healthTopics", 8);
        let get = |name: &str| {
            params
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.as_str())
        };
        assert_eq!(get("db"), Some("healthTopics"));
        assert_eq!(get("term"), Some("diabetes treatment"));
        assert_eq!(get("tool"), Some("pirgano"));
        assert_eq!(get("retmax"), Some("8"));
        assert_eq!(get("rettype"), Some("brief"));
        assert_eq!(params.len(), 5);

        assert_eq!(MAX_RESULTS, 8);
        const { assert!(REQUEST_INTERVAL_MS * 85 >= 60_000) };
        const { assert!(MAX_RESPONSE_BYTES >= 64 * 1024 && MAX_RESPONSE_BYTES <= 1024 * 1024) };

        let mut body = Vec::new();
        let chunk = vec![0u8; MAX_RESPONSE_BYTES];
        budget()
            .append(&mut body, &chunk, MAX_RESPONSE_BYTES)
            .unwrap();
        assert!(
            budget()
                .append(&mut body, &[0], MAX_RESPONSE_BYTES)
                .is_err()
        );
        assert_eq!(body.len(), MAX_RESPONSE_BYTES);

        assert!(std::ptr::eq(budget(), budget()));
    }

    #[test]
    fn cache_key_hashes_query_and_separates_db_and_limit() {
        let sensitive = "herpes treatment private query";
        let key = cache_key(ENGLISH_DB, 5, sensitive);
        assert!(key.starts_with("medlineplus:v1:healthTopics:5:"));
        assert!(!key.contains("herpes"));
        assert!(!key.contains("private"));
        assert_ne!(key, cache_key(ENGLISH_DB, 5, "another query"));
        assert_ne!(key, cache_key(SPANISH_DB, 5, sensitive));
        assert_ne!(key, cache_key(ENGLISH_DB, 4, sensitive));
        assert_eq!(key, cache_key(ENGLISH_DB, 5, sensitive));
    }

    #[tokio::test]
    async fn caches_only_positive_results_with_hashed_key() {
        let cache = CacheStore::open_in_memory().unwrap();
        let key = cache_key(ENGLISH_DB, 5, "diabetes");
        save_positive(&cache, &key, &[]).await;
        assert!(cache.get_kv(&key).await.is_none());
        cache.put_kv(&key, "[]", 60).await;
        assert!(load_cached(&cache, &key).await.is_none());

        let hits = vec![RawHit::simple(
            "https://medlineplus.gov/diabetes.html".into(),
            "Diabetes — MedlinePlus.gov".into(),
            "Diabetes is a disease.".into(),
            None,
        )];
        save_positive(&cache, &key, &hits).await;
        let loaded = load_cached(&cache, &key).await.unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].url, hits[0].url);
        assert_eq!(loaded[0].title, hits[0].title);
        assert_eq!(POSITIVE_CACHE_TTL_SECS, 12 * 60 * 60);

        let tampered_key = cache_key(ENGLISH_DB, 5, "tampered");
        cache
            .put_kv(
                &tampered_key,
                r#"[{"url":"https://evil.example/x","title":"Bad — MedlinePlus.gov","snippet":"x","published_at":null,"place":null}]"#,
                60,
            )
            .await;
        assert!(load_cached(&cache, &tampered_key).await.is_none());
    }

    #[tokio::test]
    async fn cached_search_and_early_skips_do_not_touch_network() {
        let cache = CacheStore::open_in_memory().unwrap();
        let provider = MedlinePlus::new(Client::new(), cache.clone());
        assert_eq!(provider.name(), "medlineplus");

        assert!(
            provider
                .search(&query("diabetes", "fr", 5))
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            provider
                .search(&query("   ", "en", 5))
                .await
                .unwrap()
                .is_empty()
        );

        let q = query("diabetes", "en", 5);
        let term = api_term(&q.query).unwrap();
        let key = cache_key(db_for_lang(&q.lang).unwrap(), q.limit, &term);
        let cached = vec![RawHit::simple(
            "https://medlineplus.gov/diabetes.html".into(),
            "Diabetes — MedlinePlus.gov".into(),
            "Diabetes is a disease.".into(),
            None,
        )];
        save_positive(&cache, &key, &cached).await;
        let hits = provider.search(&q).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].url, "https://medlineplus.gov/diabetes.html");
    }
}
