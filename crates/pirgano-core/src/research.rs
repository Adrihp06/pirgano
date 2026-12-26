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

    /// Server surfaces (HTTP/MCP) must use only the approved model/engine from
    /// server configuration or environment; request-level overrides are for
    /// the local operator CLI and are rejected on network surfaces.
    pub fn reject_server_overrides(&self) -> crate::Result<()> {
        if self
            .engine
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty())
            || self
                .model
                .as_deref()
                .is_some_and(|value| !value.trim().is_empty())
        {
            return Err(crate::PirganoError::Config(
                "engine/model overrides are not accepted on HTTP or MCP; configure [research] on the server"
                    .into(),
            ));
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
    /// Per-leaf JSON Pointer field support (for custom schema results and
    /// scalar/boolean traceability). Empty for old cached entries.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub field_support: BTreeMap<String, Vec<String>>,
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
            if let Err(reason) = verify_claim_support(&fact.claim, &fact.quote) {
                return Err(crate::PirganoError::Config(format!(
                    "fact `{}` is not supported by its quote: {reason}",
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
    /// JSON Pointer -> verified fact IDs supporting that leaf field.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub field_support: BTreeMap<String, Vec<String>>,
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

/// Fingerprint of the query and stored source texts. Output language, template
/// and search language are accepted for API compatibility but deliberately
/// excluded so changing only those does not repeat extraction or contradiction
/// calls on saved evidence.
pub fn evidence_fingerprint(
    query: &str,
    _template: ResearchTemplate,
    _language: &str,
    _source_language: &str,
    sources: &[EvidenceSource],
) -> String {
    let mut parts = vec![format!("query:{query}")];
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

/// Numbers in a text normalised so 1,200 / 1.200 / 1 200 and decimal
/// variants such as 1.5 / 1,5 compare equal as complete numeric tokens.
pub fn numbers(text: &str) -> std::collections::BTreeSet<String> {
    number_tokens(text)
        .into_iter()
        .map(|token| token.canonical)
        .collect()
}

#[derive(Debug, Clone)]
struct NumericToken {
    start: usize,
    end: usize,
    canonical: String,
    raw: String,
}

fn canonical_number(groups: &[String], seps: &[char], sign: &str) -> Option<String> {
    if groups.is_empty() || groups[0].is_empty() {
        return None;
    }
    let fraction_at = if seps.is_empty() {
        None
    } else {
        let last_sep = *seps.last()?;
        let last_group = groups.last()?;
        let mixed = seps.iter().any(|sep| *sep != last_sep);
        if mixed {
            Some(groups.len() - 1)
        } else if seps.len() == 1 {
            let leading_zero = groups[0].chars().all(|c| c == '0');
            if last_group.len() == 3 && !leading_zero {
                None
            } else {
                Some(1)
            }
        } else if groups[1..].iter().all(|group| group.len() == 3) {
            None
        } else {
            Some(groups.len() - 1)
        }
    };
    let (integer_digits, fraction) = match fraction_at {
        Some(index) => (groups[..index].concat(), groups[index..].concat()),
        None => (groups.concat(), String::new()),
    };
    let integer = integer_digits.trim_start_matches('0');
    let integer = if integer.is_empty() { "0" } else { integer };
    let fraction = fraction.trim_end_matches('0');
    let mut value = if fraction.is_empty() {
        integer.to_string()
    } else {
        format!("{integer}.{fraction}")
    };
    if sign.starts_with('-') && value != "0" {
        value.insert(0, '-');
    }
    Some(value)
}

fn number_tokens(text: &str) -> Vec<NumericToken> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let n = chars.len();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < n {
        let (start_byte, ch) = chars[i];
        let mut sign = "";
        if matches!(ch, '-' | '\u{2212}' | '+')
            && i + 1 < n
            && chars[i + 1].1.is_ascii_digit()
            && (i == 0 || !chars[i - 1].1.is_alphanumeric())
        {
            if ch != '+' {
                sign = "-";
            }
            i += 1;
        }
        if i >= n || !chars[i].1.is_ascii_digit() {
            i += 1;
            continue;
        }
        let mut groups: Vec<String> = Vec::new();
        let mut seps: Vec<char> = Vec::new();
        let mut current = String::new();
        while i < n && chars[i].1.is_ascii_digit() {
            current.push(chars[i].1);
            i += 1;
        }
        groups.push(current);
        loop {
            if i >= n {
                break;
            }
            let sep = chars[i].1;
            let is_sep = matches!(sep, '.' | ',' | '\'' | '\u{202f}' | '\u{00a0}' | ' ');
            if !is_sep || i + 1 >= n || !chars[i + 1].1.is_ascii_digit() {
                break;
            }
            if matches!(sep, ' ' | '\u{202f}' | '\u{00a0}' | '\'') {
                let mut j = i + 1;
                let mut count = 0usize;
                while j < n && chars[j].1.is_ascii_digit() {
                    count += 1;
                    j += 1;
                }
                if count != 3 {
                    break;
                }
            }
            seps.push(sep);
            i += 1;
            let mut group = String::new();
            while i < n && chars[i].1.is_ascii_digit() {
                group.push(chars[i].1);
                i += 1;
            }
            groups.push(group);
        }
        let end_byte = chars[i - 1].0 + chars[i - 1].1.len_utf8();
        let Some(canonical) = canonical_number(&groups, &seps, sign) else {
            continue;
        };
        out.push(NumericToken {
            start: start_byte,
            end: end_byte,
            canonical,
            raw: text[start_byte..end_byte].to_string(),
        });
    }
    out
}

#[derive(Debug, Clone)]
struct WordToken {
    start: usize,
    end: usize,
    raw: String,
    folded: String,
}

fn folded_text(text: &str) -> String {
    text.chars()
        .flat_map(|c| c.to_lowercase())
        .map(crate::tokens::fold_letter)
        .collect()
}

fn word_tokens(text: &str) -> Vec<WordToken> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut raw = String::new();
    for (index, ch) in text.char_indices() {
        if ch.is_alphanumeric() {
            if start.is_none() {
                start = Some(index);
            }
            raw.push(ch);
        } else if let Some(begin) = start.take() {
            let folded = folded_text(&raw);
            out.push(WordToken {
                start: begin,
                end: index,
                raw: std::mem::take(&mut raw),
                folded,
            });
        }
    }
    if let Some(begin) = start {
        let folded = folded_text(&raw);
        out.push(WordToken {
            start: begin,
            end: text.len(),
            raw,
            folded,
        });
    }
    out
}

fn prefixed_symbol_unit(raw: &str) -> Option<&'static str> {
    let lower = raw.trim_start().to_lowercase();
    if lower.starts_with("°c") || lower.starts_with("ºc") || lower.starts_with("℃") {
        Some("temperature:c")
    } else if lower.starts_with("°f") || lower.starts_with("ºf") || lower.starts_with("℉") {
        Some("temperature:f")
    } else {
        None
    }
}

fn multiword_unit_before(raw: &str) -> Option<&'static str> {
    let lower = raw.trim_end().to_lowercase();
    if lower.ends_with("por ciento")
        || lower.ends_with("pour cent")
        || lower.ends_with("per cent")
        || lower.ends_with("prozent")
    {
        Some("ratio:percent")
    } else {
        None
    }
}

fn multiword_unit_after(raw: &str) -> Option<&'static str> {
    let lower = raw.trim_start().to_lowercase();
    if lower.starts_with("por ciento")
        || lower.starts_with("pour cent")
        || lower.starts_with("per cent")
        || lower.starts_with("prozent")
    {
        Some("ratio:percent")
    } else {
        None
    }
}

fn adjacent_unit_word(
    text: &str,
    words: &[WordToken],
    token: &NumericToken,
) -> Option<&'static str> {
    // Symbols can sit directly before or after the number.
    let before = text[..token.start].trim_end();
    let after = text[token.end..].trim_start();
    if let Some(unit) = prefixed_symbol_unit(after).or_else(|| prefixed_symbol_unit(before)) {
        return Some(unit);
    }
    if let Some(unit) = multiword_unit_after(after).or_else(|| multiword_unit_before(before)) {
        return Some(unit);
    }
    if let Some(ch) = before.chars().last() {
        if let Some(unit) = symbol_unit(ch) {
            return Some(unit);
        }
    }
    if let Some(ch) = after.chars().next() {
        if let Some(unit) = symbol_unit(ch) {
            return Some(unit);
        }
    }
    // Immediate word on either side, skipping punctuation only (not other words).
    for word in words {
        if word.end <= token.start {
            let gap = &text[word.end..token.start];
            if gap
                .chars()
                .all(|c| c.is_whitespace() || matches!(c, '-' | '(' | ')' | ':' | ',' | '.'))
                && unit_from_word(&word.folded).is_some()
            {
                return unit_from_word(&word.folded);
            }
        }
        if word.start >= token.end {
            let gap = &text[token.end..word.start];
            if gap
                .chars()
                .all(|c| c.is_whitespace() || matches!(c, '-' | '(' | ')' | ':' | ',' | '.'))
                && unit_from_word(&word.folded).is_some()
            {
                return unit_from_word(&word.folded);
            }
            break;
        }
    }
    None
}

fn symbol_unit(ch: char) -> Option<&'static str> {
    match ch {
        '€' => Some("currency:eur"),
        '$' => Some("currency:usd"),
        '£' => Some("currency:gbp"),
        '¥' => Some("currency:jpy"),
        '%' => Some("ratio:percent"),
        _ => None,
    }
}

fn unit_from_word(word: &str) -> Option<&'static str> {
    let unit = match word {
        "eur" | "euro" | "euros" => "currency:eur",
        "usd" | "dollar" | "dollars" | "dolar" | "dolares" | "dolár" | "dólares" => {
            "currency:usd"
        }
        "gbp" | "pound" | "pounds" | "libra" | "libras" => "currency:gbp",
        "jpy" | "yen" | "yenes" => "currency:jpy",
        "kg" | "kgs" | "kilo" | "kilos" | "kilogram" | "kilograms" | "kilogramo" | "kilogramos"
        | "kilogramme" | "kilogrammes" => "mass:kg",
        "g" | "gram" | "grams" | "gramo" | "gramos" | "gramme" | "grammes" => "mass:g",
        "mg" | "milligram" | "milligrams" | "miligramo" | "miligramos" => "mass:mg",
        "lb" | "lbs" => "mass:lb",
        "oz" | "ounce" | "ounces" | "onza" | "onzas" => "mass:oz",
        "km" | "kilometer" | "kilometers" | "kilometre" | "kilometres" | "kilometro"
        | "kilometros" | "kilómetro" | "kilómetros" => "length:km",
        "cm" | "centimeter" | "centimeters" | "centimetro" | "centimetros" => "length:cm",
        "mm" | "millimeter" | "millimeters" | "milimetro" | "milimetros" => "length:mm",
        "m" | "meter" | "meters" | "metre" | "metres" | "metro" | "metros" => "length:m",
        "mi" | "mile" | "miles" | "milla" | "millas" => "length:mi",
        "ft" | "foot" | "feet" | "pie" | "pies" => "length:ft",
        "inch" | "inches" | "pulgada" | "pulgadas" => "length:in",
        "h" | "hr" | "hrs" | "hour" | "hours" | "hora" | "horas" | "heure" | "heures"
        | "stunde" | "stunden" | "ora" | "ore" => "time:hour",
        "min" | "mins" | "minute" | "minutes" | "minuto" | "minutos" => "time:minute",
        "s" | "sec" | "secs" | "second" | "seconds" | "segundo" | "segundos" => "time:second",
        "ms" | "millisecond" | "milliseconds" | "milisegundo" | "milisegundos" => "time:ms",
        "l" | "liter" | "liters" | "litre" | "litres" | "litro" | "litros" => "volume:l",
        "ml" | "milliliter" | "milliliters" | "mililitro" | "mililitros" => "volume:ml",
        "gal" | "gallon" | "gallons" => "volume:gallon",
        "w" | "watt" | "watts" | "vatio" | "vatios" => "power:w",
        "kw" | "kilowatt" | "kilowatts" => "power:kw",
        "kwh" => "energy:kwh",
        "mah" => "energy:mah",
        "wh" => "energy:wh",
        "v" | "volt" | "volts" | "voltio" | "voltios" => "voltage:v",
        "hz" => "frequency:hz",
        "khz" => "frequency:khz",
        "mhz" => "frequency:mhz",
        "ghz" => "frequency:ghz",
        "kb" => "data:kb",
        "mb" => "data:mb",
        "gb" => "data:gb",
        "tb" => "data:tb",
        "°c" | "celsius" | "centigrados" | "centígrados" => "temperature:c",
        "°f" | "fahrenheit" => "temperature:f",
        "percent" | "por ciento" | "pour cent" => "ratio:percent",
        _ => return None,
    };
    Some(unit)
}

fn unit_context(unit: &str) -> Option<&'static str> {
    let prefix = unit.split(':').next()?;
    match prefix {
        "currency" => Some("price"),
        "mass" => Some("weight"),
        "length" => Some("length"),
        "time" => Some("time"),
        "volume" => Some("capacity"),
        "power" | "energy" | "voltage" | "frequency" => Some("power"),
        "data" => Some("data"),
        "temperature" => Some("temperature"),
        "ratio" => Some("ratio"),
        _ => None,
    }
}

fn context_from_word(word: &str) -> Option<&'static str> {
    let context = match word {
        "weigh" | "weighs" | "weighed" | "weighing" | "weight" | "weights" | "pesa" | "pesan"
        | "pesar" | "pesaba" | "peso" | "pesos" | "wiegt" | "gewicht" | "pese" | "peser"
        | "poids" | "pesano" | "weegt" => "weight",
        "price" | "prices" | "priced" | "cost" | "costs" | "costing" | "precio" | "precios"
        | "cuesta" | "cuestan" | "costar" | "costo" | "coste" | "preis" | "preise" | "kostet"
        | "kosten" | "prix" | "coute" | "coûte" | "couter" | "coûter" | "prezzo" | "prezzi"
        | "costa" | "costano" | "preco" | "preço" | "custa" | "custam" | "valor" | "vale" => {
            "price"
        }
        "last" | "lasts" | "lasted" | "battery" | "batteries" | "bateria" | "batería"
        | "baterias" | "baterías" | "dura" | "duran" | "duracion" | "duración" | "autonomy"
        | "autonomia" | "autonomía" | "runtime" | "duree" | "durée" | "dauert" | "durata"
        | "duur" => "time",
        "long" | "length" | "lengths" | "wide" | "width" | "high" | "height" | "deep" | "depth"
        | "tall" | "longitud" | "largura" | "ancho" | "anchura" | "alto" | "altura" | "largo"
        | "longueur" | "largeur" | "hauteur" | "lang" | "breit" | "breite" | "hoch" | "höhe"
        | "tiefe" | "lunghezza" | "altezza" | "comprimento" | "lengte" | "hoogte" => "length",
        "capacity" | "capacidad" | "capacite" | "capacité" | "kapazitat" | "kapazität"
        | "capacita" | "capacità" | "capacidade" | "volume" | "volumen" => "capacity",
        "power" | "potencia" | "leistung" | "puissance" | "potenza" | "potência" | "speed"
        | "velocidad" | "geschwindigkeit" | "vitesse" | "velocita" | "velocità" | "velocidade"
        | "voltage" | "tension" | "tensión" | "spannung" | "frequence" | "fréquence"
        | "frequenza" | "frequencia" | "frequência" | "frequenz" => "power",
        "memory" | "ram" | "storage" | "almacenamiento" | "speicher" | "memoire" | "mémoire"
        | "memoria" | "memória" | "memorie" | "geheugen" => "data",
        "temperature" | "temperatura" | "temperatur" | "tiefsttemperatur" => "temperature",
        "resolution" | "resolucion" | "resolución" | "auflosung" | "auflösung" | "definition"
        | "définition" | "risoluzione" | "resolucao" | "resolução" | "resolutie" => "resolution",
        "discount" | "discounts" | "descuento" | "descuentos" | "rabatt" | "remise" | "sconto"
        | "desconto" | "korting" => "ratio",
        _ => return None,
    };
    Some(context)
}

fn token_context(text: &str, words: &[WordToken], token: &NumericToken) -> Option<&'static str> {
    let mut nearest: Vec<(usize, &'static str)> = Vec::new();
    for word in words {
        if word.end <= token.start {
            let gap = &text[word.end..token.start];
            let words_between = words
                .iter()
                .filter(|other| other.start >= word.end && other.end <= token.start)
                .count();
            if words_between > 4 || gap.contains(['.', '!', '?', ';', ':']) {
                continue;
            }
            if let Some(context) = context_from_word(&word.folded) {
                nearest.push((token.start.saturating_sub(word.end), context));
            }
        } else if word.start >= token.end {
            let gap = &text[token.end..word.start];
            let words_between = words
                .iter()
                .filter(|other| other.start >= token.end && other.end <= word.start)
                .count();
            if words_between > 4 || gap.contains(['.', '!', '?', ';', ':']) {
                continue;
            }
            if let Some(context) = context_from_word(&word.folded) {
                nearest.push((word.start.saturating_sub(token.end), context));
            }
        }
    }
    nearest.sort_by_key(|(distance, _)| *distance);
    nearest.first().map(|(_, context)| *context)
}

fn quantity_errors(claim: &str, quote: &str) -> Vec<String> {
    let claim_tokens = number_tokens(claim);
    if claim_tokens.is_empty() {
        return Vec::new();
    }
    let quote_tokens = number_tokens(quote);
    let claim_words = word_tokens(claim);
    let quote_words = word_tokens(quote);
    let mut errors = Vec::new();
    for token in &claim_tokens {
        let claim_unit = adjacent_unit_word(claim, &claim_words, token);
        let claim_context = token_context(claim, &claim_words, token);
        if let (Some(unit), Some(context)) = (claim_unit, claim_context) {
            if unit_context(unit).is_some_and(|expected| expected != context) {
                errors.push(format!(
                    "quantity `{}` uses {unit} in a {context} context",
                    token.raw
                ));
                continue;
            }
        }
        let same_value: Vec<&NumericToken> = quote_tokens
            .iter()
            .filter(|other| other.canonical == token.canonical)
            .collect();
        if same_value.is_empty() {
            continue;
        }
        if let Some(unit) = claim_unit {
            let has_unit = same_value.iter().any(|other| {
                adjacent_unit_word(quote, &quote_words, other) == Some(unit)
                    && context_compatible(claim_context, token_context(quote, &quote_words, other))
            });
            if !has_unit {
                errors.push(format!(
                    "quantity `{}` ({unit}) is not stated with the same unit and context in the quote",
                    token.raw
                ));
            }
        } else if claim_context.is_some()
            && !same_value.iter().any(|other| {
                context_compatible(claim_context, token_context(quote, &quote_words, other))
            })
        {
            errors.push(format!(
                "quantity `{}` is not stated in the same context in the quote",
                token.raw
            ));
        }
    }
    errors
}

fn context_compatible(claim: Option<&'static str>, quote: Option<&'static str>) -> bool {
    match (claim, quote) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DateSpec {
    year: Option<u16>,
    month: Option<u8>,
    day: Option<u8>,
}

fn month_number(word: &str) -> Option<u8> {
    let month = match word {
        "january" | "jan" | "enero" | "ene" | "janvier" | "janv" | "januar" | "gennaio" | "gen"
        | "janeiro" | "gener" | "januari" => 1,
        "february" | "feb" | "febrero" | "fevrier" | "févr" | "februar" | "febbraio" | "fev"
        | "fevereiro" | "febrer" | "februari" => 2,
        "march" | "mar" | "marzo" | "mars" | "marz" | "märz" | "marco" | "març" | "maart" => 3,
        "april" | "apr" | "abril" | "abr" | "avril" | "avr" => 4,
        "may" | "mayo" | "mai" | "maggio" | "mag" | "maio" | "mei" | "maig" => 5,
        "june" | "jun" | "junio" | "juin" | "juni" | "giugno" | "giu" | "junho" | "juny" => 6,
        "july" | "jul" | "julio" | "juillet" | "juil" | "juli" | "luglio" | "lug" | "julho"
        | "juliol" => 7,
        "august" | "aug" | "agosto" | "ago" | "aout" | "août" | "augustus" | "agost" => 8,
        "september" | "sep" | "sept" | "septiembre" | "setiembre" | "septembre" | "septembro"
        | "setembro" | "set" | "settembre" | "setembre" => 9,
        "october" | "oct" | "octubre" | "octobre" | "oktober" | "okt" | "ottobre" | "ott"
        | "outubro" | "out" => 10,
        "november" | "nov" | "noviembre" | "novembre" | "novembro" => 11,
        "december" | "dec" | "diciembre" | "decembre" | "décembre" | "dezember" | "dez"
        | "dicembre" | "dic" | "dezembro" | "desembre" => 12,
        _ => return None,
    };
    Some(month)
}

fn is_month_token(word: &WordToken, index: usize, words: &[WordToken], text: &str) -> bool {
    let Some(_) = month_number(&word.folded) else {
        return false;
    };
    let capitalized = word.raw.chars().next().is_some_and(|c| c.is_uppercase());
    if capitalized {
        return true;
    }
    // Unambiguous month names (mayo, junio, gennaio, ...) are dates even in
    // lowercase. English "may"/"march"/"mar" and similar words need a cue.
    if !matches!(word.folded.as_str(), "may" | "march" | "mar" | "marco") {
        return true;
    }
    // A bare lowercase ambiguous month needs a date cue nearby (a four-digit
    // year, an adjacent day number, an article or a preposition) so ordinary
    // words like English "may be" or "may last 30 hours" are not dates.
    let near_year = words
        .iter()
        .enumerate()
        .filter(|(i, _)| i.abs_diff(index) <= 3)
        .any(|(_, w)| {
            w.folded.chars().all(|c| c.is_ascii_digit())
                && w.folded.len() == 4
                && w.folded
                    .parse::<u16>()
                    .is_ok_and(|year| (1400..=2200).contains(&year))
        });
    if near_year {
        return true;
    }
    let near_day = words
        .iter()
        .enumerate()
        .filter(|(i, _)| i.abs_diff(index) <= 1)
        .any(|(_, w)| {
            w.folded.chars().all(|c| c.is_ascii_digit())
                && (1..=2).contains(&w.folded.len())
                && w.folded
                    .parse::<u8>()
                    .is_ok_and(|day| (1..=31).contains(&day))
        });
    if near_day {
        return true;
    }
    let date_cues = [
        "in", "on", "during", "by", "from", "until", "before", "after", "since", "of", "en", "el",
        "de", "del", "durante", "hasta", "desde", "antes", "despues", "au", "du", "le", "im", "am",
        "vom", "bis", "nel", "dal", "em", "do", "da", "para", "no", "només", "nomes", "el",
    ];
    let previous = index
        .checked_sub(1)
        .and_then(|i| words.get(i))
        .map(|w| w.folded.as_str());
    if previous.is_some_and(|w| date_cues.contains(&w)) {
        return true;
    }
    let next = words.get(index + 1).map(|w| w.folded.as_str());
    next.is_some_and(|w| matches!(w, "de" | "del" | "of" | "du"))
        || text[word.start..word.end].chars().any(|c| c == '.')
}

fn date_mentions(text: &str) -> Vec<Vec<DateSpec>> {
    static YMD: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"\b(\d{4})[-/](\d{1,2})[-/](\d{1,2})\b").unwrap()
    });
    static DMY: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"\b(\d{1,2})[-/](\d{1,2})[-/](\d{4})\b").unwrap()
    });
    static MY: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"\b(\d{1,2})[-/](\d{4})\b").unwrap());
    static YM: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"\b(\d{4})[-/](\d{1,2})\b").unwrap());
    static YEAR: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"\b((?:1[5-9]|20|21)\d{2})\b").unwrap());
    let mut out = Vec::new();
    let valid_year = |value: u16| (1400..=2200).contains(&value);
    let valid_month = |value: u8| (1..=12).contains(&value);
    let valid_day = |value: u8| (1..=31).contains(&value);
    for cap in YMD.captures_iter(text) {
        let year = cap[1].parse::<u16>().ok();
        let month = cap[2].parse::<u8>().ok();
        let day = cap[3].parse::<u8>().ok();
        if year.is_some_and(valid_year)
            && month.is_some_and(valid_month)
            && day.is_some_and(valid_day)
        {
            out.push(vec![DateSpec { year, month, day }]);
        }
    }
    for cap in DMY.captures_iter(text) {
        let a = cap[1].parse::<u8>().ok();
        let b = cap[2].parse::<u8>().ok();
        let year = cap[3].parse::<u16>().ok().filter(|y| valid_year(*y));
        let (Some(a), Some(b), Some(year)) = (a, b, year) else {
            continue;
        };
        let mut variants = Vec::new();
        if valid_month(a) && valid_day(b) {
            variants.push(DateSpec {
                year: Some(year),
                month: Some(a),
                day: Some(b),
            });
        }
        if valid_month(b) && valid_day(a) {
            variants.push(DateSpec {
                year: Some(year),
                month: Some(b),
                day: Some(a),
            });
        }
        if !variants.is_empty() {
            out.push(variants);
        }
    }
    for cap in MY.captures_iter(text) {
        let month = cap[1].parse::<u8>().ok().filter(|m| valid_month(*m));
        let year = cap[2].parse::<u16>().ok().filter(|y| valid_year(*y));
        if let (Some(month), Some(year)) = (month, year) {
            out.push(vec![DateSpec {
                year: Some(year),
                month: Some(month),
                day: None,
            }]);
        }
    }
    for cap in YM.captures_iter(text) {
        let year = cap[1].parse::<u16>().ok().filter(|y| valid_year(*y));
        let month = cap[2].parse::<u8>().ok().filter(|m| valid_month(*m));
        if let (Some(month), Some(year)) = (month, year) {
            out.push(vec![DateSpec {
                year: Some(year),
                month: Some(month),
                day: None,
            }]);
        }
    }
    let words = word_tokens(text);
    for (index, word) in words.iter().enumerate() {
        let Some(month) = month_number(&word.folded) else {
            continue;
        };
        if !is_month_token(word, index, &words, text) {
            continue;
        }
        let mut year = None;
        let mut day = None;
        for (other_index, other) in words.iter().enumerate() {
            if other_index == index || other.folded.is_empty() {
                continue;
            }
            if !other.folded.chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            if other_index.abs_diff(index) > 3 {
                continue;
            }
            if other.folded.len() == 4 {
                if let Ok(value) = other.folded.parse::<u16>() {
                    if valid_year(value) {
                        year = Some(value);
                    }
                }
            } else if other_index.abs_diff(index) <= 3 {
                let between = if other_index < index {
                    &words[other_index + 1..index]
                } else {
                    &words[index + 1..other_index]
                };
                let connectors_only = between.iter().all(|word| {
                    matches!(
                        word.folded.as_str(),
                        "de" | "del" | "of" | "du" | "d" | "den" | "di" | "le" | "el" | "the"
                    )
                });
                if (other_index.abs_diff(index) == 1 || connectors_only) && other.folded.len() <= 2
                {
                    if let Ok(value) = other.folded.parse::<u8>() {
                        if valid_day(value) {
                            day = Some(value);
                        }
                    }
                }
            }
        }
        out.push(vec![DateSpec {
            year,
            month: Some(month),
            day,
        }]);
    }
    for cap in YEAR.captures_iter(text) {
        if let Ok(year) = cap[1].parse::<u16>() {
            if valid_year(year) {
                out.push(vec![DateSpec {
                    year: Some(year),
                    month: None,
                    day: None,
                }]);
            }
        }
    }
    out
}

fn date_specs_compatible(claim: &DateSpec, quote: &DateSpec) -> bool {
    (claim.year.is_none() || quote.year == claim.year)
        && (claim.month.is_none() || quote.month == claim.month)
        && (claim.day.is_none() || quote.day == claim.day)
}

fn date_errors(claim: &str, quote: &str) -> Vec<String> {
    let claim_dates = date_mentions(claim);
    if claim_dates.is_empty() {
        return Vec::new();
    }
    let quote_dates = date_mentions(quote);
    let mut errors = Vec::new();
    for claim_variants in &claim_dates {
        let matched = claim_variants.iter().any(|claim_spec| {
            quote_dates.iter().any(|quote_variants| {
                quote_variants
                    .iter()
                    .any(|quote_spec| date_specs_compatible(claim_spec, quote_spec))
            })
        });
        if !matched {
            let show = claim_variants
                .first()
                .map(|s| format!("{:?}-{:?}-{:?}", s.year, s.month, s.day))
                .unwrap_or_default();
            errors.push(format!("date {show} is not supported by the quote"));
        }
    }
    errors
}

const NEGATION_PHRASES_TO_IGNORE: &[&str] = &[
    "not only",
    "not just",
    "no solo",
    "no unico",
    "no unica",
    "non seulement",
    "nicht nur",
    "non solo",
    "nao so",
    "no nomes",
    "no solament",
    "niet alleen",
];

const NEGATIONS: &[&str] = &[
    "not",
    "no",
    "never",
    "none",
    "neither",
    "nor",
    "without",
    "cannot",
    "cant",
    "nunca",
    "jamas",
    "sin",
    "ningun",
    "ninguna",
    "ninguno",
    "ningunos",
    "ningunas",
    "ni",
    "tampoco",
    "nadie",
    "nada",
    "nao",
    "jamais",
    "sem",
    "nenhum",
    "nenhuma",
    "nem",
    "ninguem",
    "pas",
    "sans",
    "aucun",
    "aucune",
    "rien",
    "personne",
    "non",
    "mai",
    "senza",
    "nessun",
    "nessuna",
    "neanche",
    "nemmeno",
    "niente",
    "nulla",
    "nicht",
    "kein",
    "keine",
    "keinen",
    "keinem",
    "keiner",
    "keines",
    "nie",
    "niemals",
    "ohne",
    "weder",
    "nichts",
    "niemand",
    "niet",
    "geen",
    "nooit",
    "zonder",
    "niets",
    "sense",
    "cap",
    "gens",
    "res",
    "lack",
    "lacks",
    "lacking",
    "nobody",
    "nothing",
    "nowhere",
    "unavailable",
    "unsupported",
    "incompatible",
    "indisponible",
    "indisponivel",
    "unable",
];

/// Negative single words that stand for the negation of a positive word. The
/// positive form is added to the clause tokens so "unavailable" and "available"
/// can be compared as the same topic with opposite polarity.
const ANTONYMS: &[(&str, &str)] = &[
    ("unavailable", "available"),
    ("unsupported", "supported"),
    ("incompatible", "compatible"),
    ("indisponible", "disponible"),
    ("indisponivel", "disponivel"),
    ("unable", "able"),
];

const POLARITY_STOPWORDS: &[&str] = &[
    "the", "and", "for", "with", "that", "this", "are", "was", "were", "has", "have", "its", "you",
    "your", "from", "can", "will", "also", "una", "uno", "unos", "unas", "los", "las", "del",
    "con", "por", "para", "que", "como", "mas", "muy", "este", "esta", "estos", "estas", "son",
    "tiene", "les", "des", "est", "sont", "pour", "dans", "avec", "der", "die", "das", "und",
    "mit", "ist", "sind", "von", "eine", "einen", "una", "per", "sono", "dei", "delle", "uma",
    "com", "para", "dos", "das", "nos", "nas", "its",
];

const CLAUSE_BREAK_WORDS: &[&str] = &[
    "and", "y", "e", "but", "pero", "mais", "aber", "und", "while", "whereas", "mientras", "sino",
    "though", "although", "aunque", "however", "ma", "mas", "maar", "en", "et", "ou", "or", "o",
    "u",
];

fn negation_normalized(text: &str) -> String {
    let mut normalized = folded_text(text);
    for phrase in NEGATION_PHRASES_TO_IGNORE {
        normalized = normalized.replace(phrase, " ");
    }
    normalized.replace("n't", " not")
}

fn negation_present(text: &str) -> bool {
    negation_normalized(text)
        .split(|c: char| !c.is_alphanumeric())
        .any(|token| !token.is_empty() && NEGATIONS.contains(&token))
}

/// One clause of a text with its polarity and content tokens.
#[derive(Debug, Clone)]
pub struct PolarityClause {
    pub negated: bool,
    pub tokens: Vec<String>,
}

/// Two tokens match when equal or when they share a long common prefix
/// (plural and verb endings: `auricular`/`auriculares`, `peso`/`pesa`).
pub fn polarity_token_match(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let common = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count();
    let shortest = a.chars().count().min(b.chars().count());
    shortest >= 4 && common >= shortest.saturating_sub(1).min(5)
}

/// Split text into clauses (punctuation and conjunctions) with polarity and content
/// tokens. Conservative lexical structure, not semantic understanding.
pub fn polarity_clauses(text: &str) -> Vec<PolarityClause> {
    let normalized = negation_normalized(text);
    let mut out = Vec::new();
    for piece in normalized.split(|c: char| {
        matches!(
            c,
            '.' | ';' | ':' | '!' | '?' | ',' | '(' | ')' | '\n' | '\u{2014}' | '\u{2013}'
        )
    }) {
        let mut negated = false;
        let mut tokens: Vec<String> = Vec::new();
        let mut flush = |negated: &mut bool, tokens: &mut Vec<String>| {
            if *negated || !tokens.is_empty() {
                out.push(PolarityClause {
                    negated: *negated,
                    tokens: std::mem::take(tokens),
                });
            }
            *negated = false;
        };
        for word in piece
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
        {
            if CLAUSE_BREAK_WORDS.contains(&word) {
                flush(&mut negated, &mut tokens);
                continue;
            }
            if NEGATIONS.contains(&word) {
                negated = true;
                if let Some((_, positive)) = ANTONYMS.iter().find(|(neg, _)| *neg == word) {
                    tokens.push((*positive).to_string());
                }
                continue;
            }
            if word.chars().count() < 3
                || word.chars().all(|c| c.is_ascii_digit())
                || POLARITY_STOPWORDS.contains(&word)
            {
                continue;
            }
            if !tokens.iter().any(|t| t == word) {
                tokens.push(word.to_string());
            }
        }
        flush(&mut negated, &mut tokens);
    }
    out
}

fn clause_overlap(a: &PolarityClause, b: &PolarityClause) -> bool {
    let matched = a
        .tokens
        .iter()
        .filter(|left| {
            b.tokens
                .iter()
                .any(|right| polarity_token_match(left, right))
        })
        .count();
    matched >= 2 || (matched >= 1 && a.tokens.len().min(b.tokens.len()) <= 2)
}

/// Detect a clear polarity inversion of `sentence` against the `facts` it cites:
/// some clause of the sentence shares its topic with a fact clause of opposite
/// polarity and no cited fact states the same polarity for that topic.
/// This is lexical and conservative; it does not prove semantic entailment.
pub fn polarity_conflict(sentence: &str, facts: &[&str]) -> Option<String> {
    let fact_clauses: Vec<PolarityClause> = facts
        .iter()
        .flat_map(|fact| polarity_clauses(fact))
        .collect();
    for clause in polarity_clauses(sentence) {
        if clause.tokens.is_empty() {
            continue;
        }
        let (mut opposite, mut same) = (false, false);
        for fact in &fact_clauses {
            if fact.tokens.is_empty() || !clause_overlap(&clause, fact) {
                continue;
            }
            if fact.negated == clause.negated {
                same = true;
            } else {
                opposite = true;
            }
        }
        if opposite && !same {
            let shown: Vec<&str> = clause.tokens.iter().take(4).map(String::as_str).collect();
            return Some(if clause.negated {
                format!(
                    "states a negation the cited facts affirm ({})",
                    shown.join(" ")
                )
            } else {
                format!("affirms what the cited facts negate ({})", shown.join(" "))
            });
        }
    }
    None
}

fn negation_errors(claim: &str, quote: &str) -> Vec<String> {
    let claim_negative = negation_present(claim);
    let quote_negative = negation_present(quote);
    match (claim_negative, quote_negative) {
        (false, true) => vec!["claim is affirmative while the quote is negated".into()],
        (true, false) => vec!["claim is negated while the quote is not".into()],
        _ => Vec::new(),
    }
}

fn date_number_values(claim: &str) -> std::collections::BTreeSet<String> {
    let mut values = std::collections::BTreeSet::new();
    for variants in date_mentions(claim) {
        for spec in variants {
            if let Some(year) = spec.year {
                values.insert(year.to_string());
            }
            if let Some(month) = spec.month {
                values.insert(month.to_string());
            }
            if let Some(day) = spec.day {
                values.insert(day.to_string());
            }
        }
    }
    values
}

fn number_errors(claim: &str, quote: &str) -> Vec<String> {
    let claim_numbers = numbers(claim);
    let quote_numbers = numbers(quote);
    let mut missing: Vec<String> = claim_numbers.difference(&quote_numbers).cloned().collect();
    if !missing.is_empty() && date_errors(claim, quote).is_empty() {
        // Numeric dates (12/2024) and month-name dates (diciembre de 2024) are
        // equivalent; components supplied by compatible date parsing are not
        // missing figures merely because the quote writes the month as a word.
        let date_values = date_number_values(claim);
        missing.retain(|value| !date_values.contains(value));
    }
    if missing.is_empty() {
        Vec::new()
    } else {
        vec![format!(
            "figures in claim not present in quote: {}",
            missing.join(", ")
        )]
    }
}

/// Return all deterministic support warnings for a claim and its quoted source.
/// These checks are conservative structural checks (complete numbers, units,
/// dates and negation), not a guarantee of semantic entailment.
pub fn claim_support_errors(claim: &str, quote: &str) -> Vec<String> {
    let mut errors = number_errors(claim, quote);
    errors.extend(quantity_errors(claim, quote));
    errors.extend(date_errors(claim, quote));
    errors.extend(negation_errors(claim, quote));
    errors
}

pub fn verify_claim_support(claim: &str, quote: &str) -> std::result::Result<(), String> {
    let errors = claim_support_errors(claim, quote);
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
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
    use std::collections::BTreeSet;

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
    fn complete_numbers_units_and_context_are_checked() {
        assert_eq!(numbers("1.5"), BTreeSet::from(["1.5".to_string()]));
        assert_eq!(numbers("1,5"), numbers("1.50"));
        assert_eq!(numbers("1.200,50 €"), numbers("1200,50"));
        assert!(!numbers("1.5").is_subset(&numbers("15 units")));
        // Review case: a price of 5 euros cannot come from "weighs 1.5 kg and costs 299 euros".
        let quote = "weighs 1.5 kg and costs 299 euros";
        assert!(verify_claim_support("cuesta 299 euros", quote).is_ok());
        assert!(verify_claim_support("cuesta 299", quote).is_ok());
        assert!(verify_claim_support("price is 5 euros", quote).is_err());
        assert!(verify_claim_support("pesa 299 euros", quote).is_err());
        assert!(verify_claim_support("pesa 1,5 kg", quote).is_ok());
        assert!(verify_claim_support("pesa 1.5 kilogramos", quote).is_ok());
        assert!(verify_claim_support("pesa 15 kg", quote).is_err());
        let battery = "Battery life is up to 30 hours.";
        assert!(verify_claim_support("La batería dura hasta 30 horas.", battery).is_ok());
        assert!(verify_claim_support("La batería dura 30 minutos.", battery).is_err());
        assert!(verify_claim_support("La duración es 30,5 horas.", battery).is_err());
        // Capacity/storage context must agree with data units.
        assert!(
            verify_claim_support(
                "Tiene 256 GB de almacenamiento.",
                "Tiene 256 GB de almacenamiento y memoria interna."
            )
            .is_ok()
        );
        assert!(verify_claim_support("Capacidad de 500 ml.", "Capacidad de 500 ml.").is_ok());
        // Temperature, percent and multiword unit variants.
        assert!(verify_claim_support("Temperatura de 30 °C.", "Temperatura de 30°C.").is_ok());
        assert!(verify_claim_support("Descuento del 15 por ciento.", "Descuento del 15%").is_ok());
        // French/English/Spanish grouping and decimal comma variants.
        assert_eq!(numbers("1 234,5"), numbers("1234.5"));
        assert_eq!(numbers("1.234,5"), numbers("1,234.5"));
        assert_eq!(numbers("1'234.5"), numbers("1234,5"));
    }

    #[test]
    fn negation_and_dates_are_checked_prudently() {
        let quote = "The device does not support wireless charging.";
        assert!(verify_claim_support("No admite carga inalámbrica.", quote).is_ok());
        assert!(verify_claim_support("It does not support wireless charging.", quote).is_ok());
        assert!(verify_claim_support("The device supports wireless charging.", quote).is_err());
        assert!(verify_claim_support("El dispositivo admite carga inalámbrica.", quote).is_err());
        let positive = "The device supports wireless charging.";
        assert!(verify_claim_support("El dispositivo admite carga inalámbrica.", positive).is_ok());
        assert!(verify_claim_support("It does not support wireless charging.", positive).is_err());

        assert!(verify_claim_support("May", "12/2024").is_err());
        assert!(verify_claim_support("May 2024", "12/2024").is_err());
        assert!(verify_claim_support("May 2024", "mayo de 2024").is_ok());
        assert!(verify_claim_support("mayo de 2024", "May 2024").is_ok());
        assert!(verify_claim_support("diciembre de 2024", "12/2024").is_ok());
        assert!(verify_claim_support("May 2024", "June 2024").is_err());
        assert!(verify_claim_support("2024", "May 2024").is_ok());
        assert!(verify_claim_support("May 2024", "2024").is_err());
        assert!(verify_claim_support("5 May 2024", "2024-05-05").is_ok());
        assert!(verify_claim_support("12/2024", "diciembre de 2024").is_ok());
        assert!(verify_claim_support("12/2024", "diciembre de 2025").is_err());
        assert!(verify_claim_support("5/12/2024", "5 de diciembre de 2024").is_ok());
        // Lowercase unambiguous months and ambiguous ordinary words.
        assert!(verify_claim_support("mayo de 2024", "junio de 2024").is_err());
        assert!(
            verify_claim_support(
                "The device may weigh 30 grams.",
                "The device weighs 30 grams."
            )
            .is_ok()
        );
        assert!(
            verify_claim_support(
                "It does not include a case.",
                "Il ne comprend pas de boîte."
            )
            .is_ok()
        );
        assert!(
            verify_claim_support("It includes a case.", "Il ne comprend pas de boîte.").is_err()
        );
        assert!(verify_claim_support("Es ist nicht verfügbar.", "It is not available.").is_ok());
        assert!(verify_claim_support("É gratuito.", "It is not free.").is_err());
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
