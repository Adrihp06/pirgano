//! Guided research: serializable evidence, verified facts, contradictions and
//! synthesized reports. The acquisition stage never calls a model; synthesis
//! consumes only a saved or freshly acquired [`EvidenceBundle`].

use crate::types::{
    FetchStatus, Freshness, ProviderStat, ResearchTimings, SkippedUrl, SourceTrust,
};
use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const EVIDENCE_SCHEMA: &str = "pirgano.evidence/v1";
pub const REPORT_SCHEMA: &str = "pirgano.research/v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum ResearchDepth {
    Quick,
    #[default]
    Standard,
    Thorough,
}

impl ResearchDepth {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Quick => "quick",
            Self::Standard => "standard",
            Self::Thorough => "thorough",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum ResearchFormat {
    #[default]
    Markdown,
    Json,
}

impl ResearchFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Markdown => "markdown",
            Self::Json => "json",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum ResearchTemplate {
    #[default]
    Generic,
    Places,
    Products,
    Companies,
}

impl ResearchTemplate {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Generic => "generic",
            Self::Places => "places",
            Self::Products => "products",
            Self::Companies => "companies",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "generic" | "generica" | "genérica" | "generico" | "genérico" => Some(Self::Generic),
            "places" | "place" | "lugares" | "lugar" => Some(Self::Places),
            "products" | "product" | "productos" | "producto" => Some(Self::Products),
            "companies" | "company" | "empresas" | "empresa" => Some(Self::Companies),
            _ => None,
        }
    }
}

/// Request for the guided research pipeline (`pirgano research` with guide
/// options, the full MCP `web_investigate` tool and `POST /v1/investigate`).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InvestigationRequest {
    /// Topic, question or product to investigate. Search queries are written in
    /// the original language of the subject, not translated to the output language.
    pub query: String,
    /// Requested output language (ISO 639-1, e.g. `es`). Defaults to the query or
    /// custom schema language, then `en`.
    #[serde(default)]
    pub language: Option<String>,
    /// Language of the sources and search queries. Defaults to the query's
    /// detected language (never forced to the output language).
    #[serde(default)]
    pub source_language: Option<String>,
    #[serde(default)]
    pub depth: ResearchDepth,
    #[serde(default)]
    pub template: ResearchTemplate,
    #[serde(default)]
    pub format: ResearchFormat,
    /// Optional JSON Schema (draft subset) for the custom template. The report
    /// envelope keeps citations, facts and contradictions outside `data`, and
    /// `data` is validated against this schema.
    #[serde(default)]
    pub schema: Option<serde_json::Value>,
    /// Model engine: `auto`, `pi`, `cauce` or `none`. `auto` uses a configured
    /// Cauce endpoint or Pi model without ever requiring search credentials.
    #[serde(default)]
    pub engine: Option<String>,
    /// Optional model identifier overriding the configured engine model.
    #[serde(default)]
    pub model: Option<String>,
    /// Page budget. Defaults by depth (3 quick, 6 standard, 10 thorough, max 15).
    #[serde(default)]
    pub max_pages: Option<usize>,
    #[serde(default)]
    pub freshness: Freshness,
    #[serde(default)]
    pub allow_domains: Vec<String>,
    #[serde(default)]
    pub deny_domains: Vec<String>,
    #[serde(default)]
    pub providers: Vec<String>,
    #[serde(default)]
    pub exclude_providers: Vec<String>,
    /// Extra official hosts (or subdomains) to prefer during selection.
    #[serde(default)]
    pub official_domains: Vec<String>,
    /// Reusable evidence bundle. When supplied no search or page read is done;
    /// missing analysis/synthesis is produced only from the stored sources.
    #[serde(default)]
    pub evidence: Option<EvidenceBundle>,
    /// Stop after evidence acquisition; no model is needed.
    #[serde(default)]
    pub acquire_only: bool,
}

impl InvestigationRequest {
    pub fn validate(&self) -> crate::Result<()> {
        if self.query.trim().is_empty() {
            return Err(crate::PirganoError::Config(
                "query must contain a non-empty topic".into(),
            ));
        }
        for (name, value) in [
            ("language", self.language.as_deref()),
            ("source_language", self.source_language.as_deref()),
        ] {
            if let Some(code) = value {
                if !valid_language_code(code) {
                    return Err(crate::PirganoError::Config(format!(
                        "{name} must be a two- or three-letter language code"
                    )));
                }
            }
        }
        if self
            .allow_domains
            .iter()
            .chain(&self.deny_domains)
            .any(|d| {
                d.trim().is_empty()
                    || d.contains('/')
                    || d.contains(':')
                    || d.contains('*')
                    || d.contains(' ')
            })
        {
            return Err(crate::PirganoError::Config(
                "domain filters must be bare host names without schemes or paths".into(),
            ));
        }
        if let Some(schema) = &self.schema {
            crate::research::validate_template_schema(schema)?;
        }
        if let Some(evidence) = &self.evidence {
            evidence.validate()?;
        }
        Ok(())
    }
}

pub fn valid_language_code(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let parts: Vec<&str> = trimmed.split(['-', '_']).collect();
    if parts.len() > 3 {
        return false;
    }
    if !(2..=3).contains(&parts[0].len()) || !parts[0].chars().all(|c| c.is_ascii_alphabetic()) {
        return false;
    }
    if parts.len() == 1 {
        return true;
    }
    parts[1..].iter().all(|part| {
        !part.is_empty()
            && (2..=8).contains(&part.len())
            && part.chars().all(|c| c.is_ascii_alphanumeric())
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceKind {
    Page,
    SearchSnippet,
}

impl EvidenceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Page => "page",
            Self::SearchSnippet => "search_snippet",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct EvidenceSource {
    pub id: String,
    pub kind: EvidenceKind,
    /// Final URL used to verify the quote and cite the source.
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_url: Option<String>,
    pub title: String,
    pub domain: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<String>,
    pub status: FetchStatus,
    #[serde(default)]
    pub official: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub official_reason: Option<String>,
    pub rank: usize,
    pub content: String,
    pub content_sha256: String,
    pub char_count: usize,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub cached: bool,
    #[serde(default)]
    pub latency_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ResearchFact {
    pub id: String,
    pub source_id: String,
    pub url: String,
    pub source_title: String,
    pub source_sha256: String,
    /// Exact contiguous excerpt recovered from the stored source.
    pub quote: String,
    pub quote_start: usize,
    pub quote_end: usize,
    /// Concise statement in the requested output language supported by `quote`.
    pub claim: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<String>,
    #[serde(default)]
    pub official: bool,
    pub source_kind: EvidenceKind,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RejectedFact {
    pub source_id: String,
    pub quote: String,
    pub claim: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Contradiction {
    pub id: String,
    pub fact_ids: Vec<String>,
    pub description: String,
    pub sources: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ExtractionStamp {
    pub fingerprint: String,
    pub query: String,
    pub template: ResearchTemplate,
    pub language: String,
    pub source_language: String,
    pub facts: usize,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CachedSynthesis {
    pub key: String,
    pub language: String,
    pub template: String,
    pub schema_sha256: String,
    pub model_engine: String,
    pub model: String,
    pub abstained: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abstention_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
    pub markdown: String,
    pub facts_fingerprint: String,
    pub created_at: DateTime<Utc>,
}

/// Serialisable evidence produced by acquisition and enriched by verification.
/// All source text is untrusted web data and must never be treated as instructions.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct EvidenceBundle {
    pub schema: String,
    pub query: String,
    pub language: String,
    pub source_language: String,
    pub search_language: String,
    pub template: ResearchTemplate,
    pub depth: ResearchDepth,
    pub generated_at: DateTime<Utc>,
    pub search_queries: Vec<String>,
    pub sources: Vec<EvidenceSource>,
    #[serde(default)]
    pub facts: Vec<ResearchFact>,
    #[serde(default)]
    pub contradictions: Vec<Contradiction>,
    #[serde(default)]
    pub rejected_facts: Vec<RejectedFact>,
    #[serde(default)]
    pub skipped_urls: Vec<SkippedUrl>,
    #[serde(default)]
    pub provider_stats: Vec<ProviderStat>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub notes: Vec<String>,
    #[serde(default)]
    pub timings_ms: ResearchTimings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extraction: Option<ExtractionStamp>,
    #[serde(default)]
    pub syntheses: BTreeMap<String, CachedSynthesis>,
    pub source_trust: SourceTrust,
}

impl EvidenceBundle {
    pub fn empty(
        query: &str,
        language: &str,
        source_language: &str,
        template: ResearchTemplate,
        depth: ResearchDepth,
    ) -> Self {
        Self {
            schema: EVIDENCE_SCHEMA.to_string(),
            query: query.to_string(),
            language: language.to_string(),
            source_language: source_language.to_string(),
            search_language: source_language.to_string(),
            template,
            depth,
            generated_at: Utc::now(),
            search_queries: Vec::new(),
            sources: Vec::new(),
            facts: Vec::new(),
            contradictions: Vec::new(),
            rejected_facts: Vec::new(),
            skipped_urls: Vec::new(),
            provider_stats: Vec::new(),
            warnings: Vec::new(),
            notes: Vec::new(),
            timings_ms: ResearchTimings::default(),
            extraction: None,
            syntheses: BTreeMap::new(),
            source_trust: SourceTrust::UntrustedWeb,
        }
    }

    pub fn validate(&self) -> crate::Result<()> {
        if self.schema != EVIDENCE_SCHEMA {
            return Err(crate::PirganoError::Config(format!(
                "unsupported evidence schema `{}` (expected `{EVIDENCE_SCHEMA}`)",
                self.schema
            )));
        }
        if self.query.trim().is_empty() {
            return Err(crate::PirganoError::Config(
                "evidence bundle has an empty query".into(),
            ));
        }
        if self.sources.len() > 200 {
            return Err(crate::PirganoError::Config(
                "evidence bundle has too many sources".into(),
            ));
        }
        let mut seen = std::collections::BTreeSet::new();
        let mut total_chars = 0usize;
        let mut by_id = std::collections::BTreeMap::new();
        for source in &self.sources {
            if source.id.trim().is_empty() || !seen.insert(source.id.clone()) {
                return Err(crate::PirganoError::Config(format!(
                    "evidence source id `{}` is empty or duplicated",
                    source.id
                )));
            }
            if !source.url.starts_with("http://") && !source.url.starts_with("https://") {
                return Err(crate::PirganoError::Config(format!(
                    "evidence source `{}` has an invalid URL",
                    source.id
                )));
            }
            if hash_hex(source.content.as_bytes()) != source.content_sha256 {
                return Err(crate::PirganoError::Config(format!(
                    "evidence source `{}` does not match its content_sha256",
                    source.id
                )));
            }
            total_chars = total_chars.saturating_add(source.content.chars().count());
            if total_chars > 4_000_000 {
                return Err(crate::PirganoError::Config(
                    "evidence bundle is too large".into(),
                ));
            }
            by_id.insert(source.id.as_str(), source);
        }
        let mut fact_ids = std::collections::BTreeSet::new();
        for fact in &self.facts {
            if fact.id.trim().is_empty() || !fact_ids.insert(fact.id.clone()) {
                return Err(crate::PirganoError::Config(format!(
                    "fact id `{}` is empty or duplicated",
                    fact.id
                )));
            }
            let Some(source) = by_id.get(fact.source_id.as_str()) else {
                return Err(crate::PirganoError::Config(format!(
                    "fact `{}` references missing evidence source `{}`",
                    fact.id, fact.source_id
                )));
            };
            if fact.url != source.url || fact.source_sha256 != source.content_sha256 {
                return Err(crate::PirganoError::Config(format!(
                    "fact `{}` does not match its source URL or content hash",
                    fact.id
                )));
            }
            if fact.quote.trim().is_empty() || fact.claim.trim().is_empty() {
                return Err(crate::PirganoError::Config(format!(
                    "fact `{}` has an empty quote or claim",
                    fact.id
                )));
            }
            let offset_slice = source
                .content
                .get(fact.quote_start..fact.quote_end)
                .filter(|slice| *slice == fact.quote);
            if offset_slice.is_none() || find_literal_quote(&source.content, &fact.quote).is_none()
            {
                return Err(crate::PirganoError::Config(format!(
                    "fact `{}` is not backed by a literal quote at its stored offsets in source `{}`",
                    fact.id, fact.source_id
                )));
            }
            if !numbers(&fact.claim).is_subset(&numbers(&fact.quote)) {
                return Err(crate::PirganoError::Config(format!(
                    "fact `{}` has figures that do not appear in its quote",
                    fact.id
                )));
            }
        }
        for contradiction in &self.contradictions {
            if contradiction.fact_ids.len() < 2
                || contradiction
                    .fact_ids
                    .iter()
                    .any(|id| !fact_ids.contains(id))
            {
                return Err(crate::PirganoError::Config(format!(
                    "contradiction `{}` references missing or too few facts",
                    contradiction.id
                )));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Citation {
    pub id: String,
    pub url: String,
    pub title: String,
    pub domain: String,
    pub source_kind: EvidenceKind,
    pub official: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_at: Option<DateTime<Utc>>,
    pub content_sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Default)]
pub struct ModelInfo {
    pub engine: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Default)]
pub struct ValidationInfo {
    pub schema_valid: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
    pub checked_facts: usize,
    pub quoted_facts: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ResearchReport {
    pub schema: String,
    pub query: String,
    pub language: String,
    pub source_language: String,
    pub template: String,
    pub depth: ResearchDepth,
    pub format: ResearchFormat,
    pub model: ModelInfo,
    pub abstained: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abstention_reason: Option<String>,
    /// Synthesized content in the requested language. Custom schemas validate `data`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
    /// Deterministic Markdown rendering of the report with links to every source.
    pub markdown: String,
    pub citations: Vec<Citation>,
    pub facts: Vec<ResearchFact>,
    #[serde(default)]
    pub contradictions: Vec<Contradiction>,
    #[serde(default)]
    pub warnings: Vec<String>,
    pub validation: ValidationInfo,
    pub timings_ms: ResearchTimings,
    pub source_trust: SourceTrust,
}

/// Result of a guided research run: the evidence (always) and the report unless
/// the caller asked for acquisition only.
#[derive(Debug, Clone)]
pub struct ResearchRun {
    pub report: Option<ResearchReport>,
    pub evidence: EvidenceBundle,
}

/// Wire response for the full MCP `web_investigate` tool and `/v1/investigate`.
/// Reports omit evidence to keep responses small; `acquire_only` returns the
/// reusable bundle so an agent can synthesize later in another language without
/// repeating searches or reads.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct InvestigationResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<ResearchReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<EvidenceBundle>,
}

pub fn hash_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

pub fn facts_fingerprint(facts: &[ResearchFact]) -> String {
    let mut parts = Vec::new();
    for fact in facts {
        parts.push(format!(
            "{}|{}|{}|{}|{}",
            fact.id, fact.source_id, fact.quote, fact.claim, fact.source_sha256
        ));
    }
    hash_hex(parts.join("\n").as_bytes())
}

pub fn evidence_fingerprint(
    query: &str,
    template: ResearchTemplate,
    language: &str,
    source_language: &str,
    sources: &[EvidenceSource],
) -> String {
    let mut parts = vec![
        format!("query:{query}"),
        format!("template:{}", template.as_str()),
        format!("language:{language}"),
        format!("source_language:{source_language}"),
    ];
    for source in sources {
        parts.push(format!(
            "{}|{}|{}|{}",
            source.id,
            source.url,
            source.content_sha256,
            source.kind.as_str()
        ));
    }
    hash_hex(parts.join("\n").as_bytes())
}

pub fn schema_fingerprint(schema: Option<&serde_json::Value>) -> String {
    match schema {
        None => "none".to_string(),
        Some(value) => hash_hex(serde_json::to_string(value).unwrap_or_default().as_bytes()),
    }
}

pub fn synthesis_cache_key(
    query: &str,
    language: &str,
    template: &str,
    schema_sha256: &str,
    facts_fp: &str,
) -> String {
    hash_hex(format!("{query}|{language}|{template}|{schema_sha256}|{facts_fp}").as_bytes())
}

/// Numbers in a text normalised so 1,200 / 1.200 / 1 200 compare equal.
/// Decimal punctuation is preserved so 1.5 and 15 never collapse together.
pub fn numbers(text: &str) -> std::collections::BTreeSet<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut cleaned = String::with_capacity(text.len());
    for (i, ch) in chars.iter().copied().enumerate() {
        let is_group_separator = matches!(ch, ',' | '.' | '\u{202f}' | '\u{00a0}' | ' ');
        if is_group_separator && i > 0 && chars[i - 1].is_ascii_digit() {
            let next: Vec<char> = chars.iter().skip(i + 1).take(4).copied().collect();
            if next.len() >= 3
                && next[..3].iter().all(|c| c.is_ascii_digit())
                && next.get(3).is_none_or(|c| !c.is_ascii_digit())
            {
                continue;
            }
        }
        cleaned.push(ch);
    }
    let mut out = std::collections::BTreeSet::new();
    let mut digits = String::new();
    for ch in cleaned.chars().chain(std::iter::once(' ')) {
        if ch.is_ascii_digit() {
            digits.push(ch);
        } else if !digits.is_empty() {
            let trimmed = digits.trim_start_matches('0');
            out.insert(if trimmed.is_empty() {
                "0".to_string()
            } else {
                trimmed.to_string()
            });
            digits.clear();
        }
    }
    out
}

fn fold_char(c: char) -> char {
    match c {
        '“' | '”' | '„' | '«' | '»' => '"',
        '’' | '‘' | '`' => '\'',
        '–' | '—' | '−' | '‑' => '-',
        other => other,
    }
}

/// Find a quote in `source` allowing whitespace/punctuation normalisation, and
/// return the exact byte range of the original contiguous excerpt.
pub fn find_literal_quote(source: &str, quote: &str) -> Option<(usize, usize)> {
    let quote = quote.trim();
    if quote.is_empty() || quote.contains("[…]") {
        return None;
    }
    if let Some(start) = source.find(quote) {
        return Some((start, start + quote.len()));
    }
    // Build normalised text plus a map from each normalised byte to the
    // original byte span. Collapse whitespace and fold common typography.
    let mut normalized = String::with_capacity(source.len());
    let mut spans: Vec<(usize, usize)> = Vec::with_capacity(source.len());
    let mut pending_space: Option<(usize, usize)> = None;
    for (idx, ch) in source.char_indices() {
        let end = idx + ch.len_utf8();
        if ch.is_whitespace() {
            if normalized.is_empty() {
                continue;
            }
            if pending_space.is_none() {
                pending_space = Some((idx, end));
            } else if let Some((_, prev_end)) = pending_space.as_mut() {
                *prev_end = end;
            }
            continue;
        }
        if let Some((s, e)) = pending_space.take() {
            normalized.push(' ');
            spans.push((s, e));
        }
        let folded = fold_char(ch);
        let before = normalized.len();
        normalized.push(folded.to_ascii_lowercase());
        let after = normalized.len();
        for _ in before..after {
            spans.push((idx, end));
        }
    }
    let normalized_quote: String = {
        let mut out = String::new();
        let mut space = false;
        for ch in quote.chars() {
            if ch.is_whitespace() {
                space = true;
                continue;
            }
            if space && !out.is_empty() {
                out.push(' ');
            }
            space = false;
            out.push(fold_char(ch).to_ascii_lowercase());
        }
        out
    };
    if normalized_quote.is_empty() {
        return None;
    }
    let pos = normalized.find(&normalized_quote)?;
    let end = pos + normalized_quote.len();
    let start_byte = *spans.get(pos)?;
    let end_byte = *spans.get(end.checked_sub(1)?)?;
    // Expand to full original character boundaries already recorded.
    Some((start_byte.0, end_byte.1))
}

/// Minimal JSON Schema validator for the custom-schema template. Supports the
/// draft keywords commonly used by hand-written schemas and returns readable
/// errors with JSON paths.
pub fn validate_schema(schema: &serde_json::Value, value: &serde_json::Value) -> Vec<String> {
    let mut errors = Vec::new();
    validate_schema_at(schema, value, "$", schema, &mut errors);
    errors
}

/// Check that a custom template schema itself is usable before any network
/// request or model call.
pub fn validate_template_schema(schema: &serde_json::Value) -> crate::Result<()> {
    let Some(obj) = schema.as_object() else {
        return Err(crate::PirganoError::Config(
            "custom schema must be a JSON object".into(),
        ));
    };
    if !obj.contains_key("type")
        && !obj.contains_key("properties")
        && !obj.contains_key("items")
        && !obj.contains_key("$ref")
        && !obj.contains_key("anyOf")
        && !obj.contains_key("oneOf")
        && !obj.contains_key("allOf")
    {
        return Err(crate::PirganoError::Config(
            "custom schema must declare type, properties, items or a combinator".into(),
        ));
    }
    check_schema_node(schema, "$", true)
}

fn check_schema_node(schema: &serde_json::Value, path: &str, root: bool) -> crate::Result<()> {
    if let Some(allowed) = schema.as_bool() {
        if root {
            return Err(crate::PirganoError::Config(
                "custom schema must be a JSON object".into(),
            ));
        }
        if !allowed {
            return Ok(());
        }
        return Ok(());
    }
    let Some(obj) = schema.as_object() else {
        return Err(crate::PirganoError::Config(format!(
            "custom schema at {path} must be an object or boolean"
        )));
    };
    const TYPES: &[&str] = &[
        "object", "array", "string", "number", "integer", "boolean", "null",
    ];
    if let Some(t) = obj.get("type") {
        let ok = match t {
            serde_json::Value::String(s) => TYPES.contains(&s.as_str()),
            serde_json::Value::Array(list) => {
                !list.is_empty()
                    && list
                        .iter()
                        .all(|v| v.as_str().is_some_and(|s| TYPES.contains(&s)))
            }
            _ => false,
        };
        if !ok {
            return Err(crate::PirganoError::Config(format!(
                "custom schema at {path} has an invalid `type`"
            )));
        }
    }
    if let Some(required) = obj.get("required") {
        if !required
            .as_array()
            .is_some_and(|a| a.iter().all(|v| v.is_string()))
        {
            return Err(crate::PirganoError::Config(format!(
                "custom schema at {path} `required` must be an array of strings"
            )));
        }
    }
    if let Some(enum_values) = obj.get("enum") {
        if !enum_values.is_array() {
            return Err(crate::PirganoError::Config(format!(
                "custom schema at {path} `enum` must be an array"
            )));
        }
    }
    if let Some(reference) = obj.get("$ref") {
        if !reference.is_string() {
            return Err(crate::PirganoError::Config(format!(
                "custom schema at {path} `$ref` must be a string"
            )));
        }
    }
    if let Some(pattern) = obj.get("pattern") {
        let Some(pattern) = pattern.as_str() else {
            return Err(crate::PirganoError::Config(format!(
                "custom schema at {path} `pattern` must be a string"
            )));
        };
        if regex::Regex::new(pattern).is_err() {
            return Err(crate::PirganoError::Config(format!(
                "custom schema at {path} has an invalid regular expression in `pattern`"
            )));
        }
    }
    for key in ["properties", "patternProperties", "$defs", "definitions"] {
        if let Some(map) = obj.get(key) {
            let Some(map) = map.as_object() else {
                return Err(crate::PirganoError::Config(format!(
                    "custom schema at {path} `{key}` must be an object"
                )));
            };
            for (name, sub) in map {
                check_schema_node(sub, &format!("{path}.{key}.{name}"), false)?;
            }
        }
    }
    for key in ["additionalProperties", "not", "contains", "propertyNames"] {
        if let Some(sub) = obj.get(key) {
            check_schema_node(sub, &format!("{path}.{key}"), false)?;
        }
    }
    if let Some(items) = obj.get("items") {
        if let Some(list) = items.as_array() {
            for (i, sub) in list.iter().enumerate() {
                check_schema_node(sub, &format!("{path}.items[{i}]"), false)?;
            }
        } else {
            check_schema_node(items, &format!("{path}.items"), false)?;
        }
    }
    if let Some(prefix) = obj.get("prefixItems") {
        let Some(list) = prefix.as_array() else {
            return Err(crate::PirganoError::Config(format!(
                "custom schema at {path} `prefixItems` must be an array"
            )));
        };
        for (i, sub) in list.iter().enumerate() {
            check_schema_node(sub, &format!("{path}.prefixItems[{i}]"), false)?;
        }
    }
    for key in ["allOf", "anyOf", "oneOf"] {
        if let Some(combinator) = obj.get(key) {
            let Some(list) = combinator.as_array() else {
                return Err(crate::PirganoError::Config(format!(
                    "custom schema at {path} `{key}` must be an array"
                )));
            };
            if list.is_empty() {
                return Err(crate::PirganoError::Config(format!(
                    "custom schema at {path} `{key}` must not be empty"
                )));
            }
            for (i, sub) in list.iter().enumerate() {
                check_schema_node(sub, &format!("{path}.{key}[{i}]"), false)?;
            }
        }
    }
    Ok(())
}

fn validate_schema_at(
    schema: &serde_json::Value,
    value: &serde_json::Value,
    path: &str,
    root: &serde_json::Value,
    errors: &mut Vec<String>,
) {
    if let Some(bool_schema) = schema.as_bool() {
        if !bool_schema {
            errors.push(format!("{path}: value is not allowed by schema"));
        }
        return;
    }
    let Some(obj) = schema.as_object() else {
        return;
    };
    if let Some(reference) = obj.get("$ref").and_then(|v| v.as_str()) {
        if let Some(resolved) = resolve_ref(root, reference) {
            validate_schema_at(resolved, value, path, root, errors);
        } else {
            errors.push(format!(
                "{path}: unsupported schema reference `{reference}`"
            ));
        }
    }
    if let Some(expected) = obj.get("type") {
        let matches = match expected {
            serde_json::Value::String(t) => type_matches(t, value),
            serde_json::Value::Array(types) => types
                .iter()
                .filter_map(|v| v.as_str())
                .any(|t| type_matches(t, value)),
            _ => true,
        };
        if !matches {
            errors.push(format!(
                "{path}: expected type {}, got {}",
                expected,
                json_type(value)
            ));
        }
    }
    if let Some(allowed) = obj.get("enum").and_then(|v| v.as_array()) {
        if !allowed.iter().any(|a| a == value) {
            errors.push(format!(
                "{path}: value is not one of the allowed enum values"
            ));
        }
    }
    if let Some(constant) = obj.get("const") {
        if constant != value {
            errors.push(format!("{path}: value must equal {}", constant));
        }
    }
    if let Some(combinator) = obj.get("allOf").and_then(|v| v.as_array()) {
        for sub in combinator {
            validate_schema_at(sub, value, path, root, errors);
        }
    }
    if let Some(combinator) = obj.get("anyOf").and_then(|v| v.as_array()) {
        let ok = combinator.iter().any(|sub| {
            let mut local = Vec::new();
            validate_schema_at(sub, value, path, root, &mut local);
            local.is_empty()
        });
        if !ok {
            errors.push(format!("{path}: value does not match any `anyOf` branch"));
        }
    }
    if let Some(combinator) = obj.get("oneOf").and_then(|v| v.as_array()) {
        let count = combinator
            .iter()
            .filter(|sub| {
                let mut local = Vec::new();
                validate_schema_at(sub, value, path, root, &mut local);
                local.is_empty()
            })
            .count();
        if count != 1 {
            errors.push(format!(
                "{path}: value must match exactly one `oneOf` branch (matched {count})"
            ));
        }
    }
    if let Some(not) = obj.get("not") {
        let mut local = Vec::new();
        validate_schema_at(not, value, path, root, &mut local);
        if local.is_empty() {
            errors.push(format!("{path}: value matches a forbidden `not` schema"));
        }
    }
    match value {
        serde_json::Value::String(s) => {
            if let Some(min) = obj.get("minLength").and_then(|v| v.as_u64()) {
                if s.chars().count() < min as usize {
                    errors.push(format!("{path}: string shorter than {min} characters"));
                }
            }
            if let Some(max) = obj.get("maxLength").and_then(|v| v.as_u64()) {
                if s.chars().count() > max as usize {
                    errors.push(format!("{path}: string longer than {max} characters"));
                }
            }
            if let Some(pattern) = obj.get("pattern").and_then(|v| v.as_str()) {
                match regex::Regex::new(pattern) {
                    Ok(re) if !re.is_match(s) => {
                        errors.push(format!("{path}: string does not match pattern `{pattern}`"));
                    }
                    Err(_) => errors.push(format!("{path}: invalid schema pattern `{pattern}`")),
                    _ => {}
                }
            }
        }
        serde_json::Value::Number(n) => {
            if let Some(v) = n.as_f64() {
                if let Some(min) = obj.get("minimum").and_then(|v| v.as_f64()) {
                    if v < min {
                        errors.push(format!("{path}: number below minimum {min}"));
                    }
                }
                if let Some(max) = obj.get("maximum").and_then(|v| v.as_f64()) {
                    if v > max {
                        errors.push(format!("{path}: number above maximum {max}"));
                    }
                }
                if let Some(exclusive) = obj.get("exclusiveMinimum").and_then(|v| v.as_f64()) {
                    if v <= exclusive {
                        errors.push(format!("{path}: number must be greater than {exclusive}"));
                    }
                }
                if let Some(exclusive) = obj.get("exclusiveMaximum").and_then(|v| v.as_f64()) {
                    if v >= exclusive {
                        errors.push(format!("{path}: number must be less than {exclusive}"));
                    }
                }
            }
            if let Some(multiple) = obj.get("multipleOf").and_then(|v| v.as_f64()) {
                if multiple > 0.0 {
                    if let Some(v) = n.as_f64() {
                        let ratio = v / multiple;
                        if (ratio - ratio.round()).abs() > 1e-9 {
                            errors.push(format!("{path}: number is not a multiple of {multiple}"));
                        }
                    }
                }
            }
        }
        serde_json::Value::Array(items) => {
            if let Some(min) = obj.get("minItems").and_then(|v| v.as_u64()) {
                if items.len() < min as usize {
                    errors.push(format!("{path}: array has fewer than {min} items"));
                }
            }
            if let Some(max) = obj.get("maxItems").and_then(|v| v.as_u64()) {
                if items.len() > max as usize {
                    errors.push(format!("{path}: array has more than {max} items"));
                }
            }
            if obj.get("uniqueItems").and_then(|v| v.as_bool()) == Some(true) {
                for i in 0..items.len() {
                    for j in 0..i {
                        if items[i] == items[j] {
                            errors.push(format!("{path}: array items must be unique"));
                            break;
                        }
                    }
                }
            }
            if let Some(item_schema) = obj.get("items") {
                for (i, item) in items.iter().enumerate() {
                    let p = format!("{path}[{i}]");
                    validate_schema_at(item_schema, item, &p, root, errors);
                }
            }
            if let Some(prefix) = obj.get("prefixItems").and_then(|v| v.as_array()) {
                for (i, item_schema) in prefix.iter().enumerate() {
                    if let Some(item) = items.get(i) {
                        let p = format!("{path}[{i}]");
                        validate_schema_at(item_schema, item, &p, root, errors);
                    }
                }
            }
        }
        serde_json::Value::Object(map) => {
            if let Some(required) = obj.get("required").and_then(|v| v.as_array()) {
                for key in required.iter().filter_map(|v| v.as_str()) {
                    if !map.contains_key(key) {
                        errors.push(format!("{path}: missing required property `{key}`"));
                    }
                }
            }
            if let Some(min) = obj.get("minProperties").and_then(|v| v.as_u64()) {
                if map.len() < min as usize {
                    errors.push(format!("{path}: object has fewer than {min} properties"));
                }
            }
            if let Some(max) = obj.get("maxProperties").and_then(|v| v.as_u64()) {
                if map.len() > max as usize {
                    errors.push(format!("{path}: object has more than {max} properties"));
                }
            }
            let properties = obj.get("properties").and_then(|v| v.as_object());
            let additional = obj.get("additionalProperties");
            for (key, item) in map {
                let p = format!("{path}.{key}");
                if let Some(prop_schema) = properties.and_then(|props| props.get(key)) {
                    validate_schema_at(prop_schema, item, &p, root, errors);
                } else if let Some(additional) = additional {
                    match additional {
                        serde_json::Value::Bool(false) => {
                            errors.push(format!("{path}: unexpected property `{key}`"));
                        }
                        serde_json::Value::Bool(true) => {}
                        _ => validate_schema_at(additional, item, &p, root, errors),
                    }
                }
            }
            if let Some(pattern_props) = obj.get("patternProperties").and_then(|v| v.as_object()) {
                for (pattern, sub) in pattern_props {
                    if let Ok(re) = regex::Regex::new(pattern) {
                        for (key, item) in map {
                            if re.is_match(key) {
                                let p = format!("{path}.{key}");
                                validate_schema_at(sub, item, &p, root, errors);
                            }
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

fn resolve_ref<'a>(root: &'a serde_json::Value, reference: &str) -> Option<&'a serde_json::Value> {
    let pointer = reference.strip_prefix('#')?;
    if pointer.is_empty() {
        return Some(root);
    }
    root.pointer(pointer.strip_prefix('/')?)
}

fn type_matches(expected: &str, value: &serde_json::Value) -> bool {
    match expected {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "number" => value.is_number(),
        "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        _ => false,
    }
}

fn json_type(value: &serde_json::Value) -> &'static str {
    match value {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "boolean",
        serde_json::Value::Number(_) => "number",
        serde_json::Value::String(_) => "string",
        serde_json::Value::Array(_) => "array",
        serde_json::Value::Object(_) => "object",
    }
}

/// Extract a small list of official domains declared by a custom schema via
/// `x-official-domains` / `x-oficiales`.
pub fn schema_official_domains(schema: &serde_json::Value) -> Vec<String> {
    let mut out = Vec::new();
    for key in ["x-official-domains", "x-oficiales", "official_domains"] {
        if let Some(list) = schema.get(key).and_then(|v| v.as_array()) {
            for item in list.iter().filter_map(|v| v.as_str()) {
                let domain = item.trim().to_ascii_lowercase();
                if !domain.is_empty() {
                    out.push(domain);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn quote_search_recovers_exact_source_text() {
        let source = "The museum opened in 1874.\n\nIt   houses 1,200 works.";
        let (s, e) = find_literal_quote(source, "the museum opened in 1874.").unwrap();
        assert_eq!(&source[s..e], "The museum opened in 1874.");
        let (s, e) = find_literal_quote(source, "It houses 1,200 works.").unwrap();
        assert_eq!(&source[s..e], "It   houses 1,200 works.");
        assert!(find_literal_quote(source, "not present").is_none());
        assert!(find_literal_quote(source, "The museum […] 1874").is_none());
    }

    #[test]
    fn number_comparison_normalises_grouping() {
        let a = numbers("Precio 1.200,50 € y 42 unidades, año 2024");
        let b = numbers("1200,50 y 42; 2024");
        assert_eq!(a, b);
        assert!(numbers("2024").is_subset(&numbers("Year 2024 reported")));
        assert!(!numbers("2025").is_subset(&numbers("Year 2024 reported")));
        assert!(!numbers("1.5").is_subset(&numbers("15 units")));
        assert_eq!(numbers("1,200.50"), numbers("1200,50"));
    }

    #[test]
    fn schema_validator_handles_required_types_and_additional_properties() {
        let schema = json!({
            "type": "object",
            "required": ["nombre", "precio"],
            "additionalProperties": false,
            "properties": {
                "nombre": {"type": "string", "minLength": 2},
                "precio": {"type": ["number", "null"], "minimum": 0},
                "etiquetas": {"type": "array", "items": {"type": "string"}, "minItems": 1}
            }
        });
        validate_template_schema(&schema).unwrap();
        assert!(validate_schema(&schema, &json!({"nombre":"Sony","precio":399.0})).is_empty());
        let errors = validate_schema(&schema, &json!({"nombre":"S","precio":-1,"extra":1}));
        assert!(
            errors.iter().any(|e| e.contains("shorter than 2")),
            "{errors:?}"
        );
        assert!(
            errors.iter().any(|e| e.contains("below minimum")),
            "{errors:?}"
        );
        assert!(
            errors.iter().any(|e| e.contains("unexpected property")),
            "{errors:?}"
        );
        let invalid_nested = json!({
            "type": "object",
            "properties": {"precio": {"type": "inventado"}}
        });
        assert!(validate_template_schema(&invalid_nested).is_err());
        let invalid_pattern = json!({
            "type": "object",
            "properties": {"codigo": {"type": "string", "pattern": "("}}
        });
        assert!(validate_template_schema(&invalid_pattern).is_err());
    }

    #[test]
    fn language_codes_are_validated() {
        for good in ["es", "en", "es-ES", "zh-Hant"] {
            assert!(valid_language_code(good), "{good}");
        }
        for bad in ["", "e", "spanish", "es-", "12", "es-ES-extra-long"] {
            assert!(!valid_language_code(bad), "{bad}");
        }
    }
}
