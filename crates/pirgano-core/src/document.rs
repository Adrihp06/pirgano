//! Versioned, opt-in contract for public-document discovery and reading.
use crate::{ExtractedLink, ProviderStat, SourceTrust};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use url::Url;

pub const DOCUMENT_SCHEMA: &str = "pirgano.documents/v1";

/// The ordinary search normalizer strips trailing slashes. Preserve them in document keys:
/// `/page` and `/page/` may have observably different redirect/access policies.
pub fn document_url_key(raw: &str) -> Option<String> {
    let input = Url::parse(raw).ok()?;
    let mut normalized = Url::parse(&crate::url_norm::normalize_url(raw)?).ok()?;
    if input.path().ends_with('/') && !normalized.path().ends_with('/') {
        let path = format!("{}/", normalized.path());
        normalized.set_path(&path);
    }
    Some(normalized.to_string())
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct DocumentRequest {
    /// A focused search query. Omit for read-only mode with supplied URLs.
    pub query: Option<String>,
    /// Set false to use query only to rank known URLs/index links, without external search.
    pub search_web: Option<bool>,
    /// Explicit opt-in for Wikidata website leads; never grants permission to fetch those URLs.
    pub include_wikidata: bool,
    /// Known public URLs to consider alongside search results. They are never sent to a search provider.
    pub urls: Vec<String>,
    /// Optional known publisher text index (`llms.txt`) or sitemap URLs, at most two.
    pub indexes: Vec<String>,
    /// Exact publisher host names that the caller has independently verified, in priority order.
    /// Overrides operator host defaults. Search results alone never authorize a read.
    pub publisher_hosts: Vec<String>,
    pub language: Option<String>,
    pub locality: Option<String>,
    /// Zero for discovery only; otherwise one or two independently selected publishers.
    pub max_documents: Option<usize>,
    /// Combined estimated budget for document text and facet evidence (not JSON overhead).
    pub max_tokens: Option<usize>,
    /// Whole operation including search and page reads.
    pub time_budget_ms: Option<u64>,
    /// Off by default. When on, still only permits same-origin redirects checked at every hop.
    pub follow_same_origin: bool,
    /// Set by the public Places workflow, never by a request.
    #[serde(skip)]
    #[schemars(skip)]
    pub follow_same_site: bool,
    /// Opt in per request; also requires a trusted local renderer configured by the operator.
    pub allow_js: bool,
    /// Extract page JSON-LD objects matching these types. Claims are not verified.
    pub schema_types: Vec<String>,
    /// Optional generic facets to find supporting passages for; keys are labels, values keywords.
    pub facets: BTreeMap<String, Vec<String>>,
    /// Bypass the short-lived cache for static reads.
    pub refresh: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DocumentResponse {
    pub schema: String,
    pub candidates: Vec<DocumentCandidate>,
    pub documents: Vec<DocumentResult>,
    pub provider_stats: Vec<ProviderStat>,
    /// Attributed catalog records, not read pages or excerpts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub structured_places: Vec<DocumentPlace>,
    /// Typed catalog leads that failed verification; never factual place evidence.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unverified_places: Vec<UnverifiedDocumentPlace>,
    pub outcome: DocumentOutcome,
    pub facets_without_evidence: Vec<String>,
    pub indexes: Vec<DocumentIndex>,
    pub warnings: Vec<String>,
    pub latency_ms: u64,
    pub timings: DocumentTimings,
    pub source_trust: SourceTrust,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DocumentOutcome {
    EvidenceFound,
    StructuredEvidenceOnly,
    UnverifiedPlace,
    PartialFacetEvidence,
    NoFacetEvidence,
    Busy,
    DiscoveryOnly,
    NoCandidates,
    NoEligiblePublisher,
    SearchIncomplete,
    NoUsableDocument,
    Deadline,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DocumentPlace {
    /// Populated field -> Photon property path on the attributed OSM object.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub field_sources: BTreeMap<String, String>,
    pub name: String,
    /// Matching municipality from the catalog's city field.
    pub locality: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub district: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
    pub osm_source_url: String,
    pub attribution: String,
    pub lat: f64,
    pub lon: f64,
    pub street_address: Option<String>,
    pub postal_code: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct DocumentPlaceLookup {
    pub place: Option<DocumentPlace>,
    pub unverified: Vec<UnverifiedDocumentPlace>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct UnverifiedDocumentPlace {
    pub name: String,
    pub osm_source_url: String,
    pub attribution: String,
    pub reported_city: Option<String>,
    pub reported_district: Option<String>,
    pub reported_locality: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported_country: Option<String>,
    pub reason: PlaceVerificationReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PlaceVerificationReason {
    CityConflict,
    CityUnconfirmed,
    CountryConflict,
    CountryUnconfirmed,
    InvalidCoordinates,
    ConflictingObject,
    AmbiguousMatch,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DocumentCandidate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovered_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_observation: Option<DocumentHttp>,
    /// Selection-stage diagnostic, distinct from subsequent page verification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped_reason: Option<String>,
    pub url: String,
    pub normalized_url: String,
    pub title: Option<String>,
    /// Search preview only; not a quote from the document.
    pub snippet: Option<String>,
    pub discovery_sources: Vec<String>,
    pub publisher: Option<String>,
    pub rank: usize,
    /// Whether a read was selected, not whether the candidate verified.
    pub selected: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unverified_reason: Option<DocumentReason>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DocumentIndex {
    pub url: String,
    pub links_considered: usize,
    pub truncated: bool,
    pub reason: Option<DocumentReason>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DocumentResult {
    pub candidate_rank: usize,
    pub page: DocumentPage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DocumentReason {
    InvalidUrl,
    DomainPolicy,
    SsrfBlocked,
    RobotsDenied,
    RobotsUnavailable,
    Dns,
    Transport,
    Timeout,
    RedirectPolicy,
    AccessDenied,
    RateLimited,
    HttpError,
    UnsupportedType,
    TooLarge,
    EmptyText,
    EntityUnconfirmed,
    LocalityUnconfirmed,
    LocalityConflict,
    JsRequired,
    RendererUnavailable,
    RendererFailed,
    ExtractionFailed,
    PdfTextUnavailable,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct DocumentHttp {
    /// Last robots response, independent of the content GET.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub robots_status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub robots_detail: Option<String>,
    /// Static document GET attempts, excluding DNS, robots, cache hits and rendering.
    #[serde(default)]
    pub content_attempts: usize,
    pub initial_status: Option<u16>,
    /// Untrusted header value, not authorization to access the target.
    pub location: Option<String>,
    pub final_status: Option<u16>,
    pub last_location: Option<String>,
    pub redirect_followed: bool,
    pub last_response_url: Option<String>,
    pub robots: DocumentRobots,
    #[serde(skip)]
    #[schemars(skip)]
    pub cache_seconds: Option<u64>,
    /// Where the last robots request was redirected.
    #[serde(skip)]
    #[schemars(skip)]
    pub robots_location: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DocumentRobots {
    #[default]
    NotChecked,
    Allowed,
    Denied,
    Unavailable,
}

impl DocumentHttp {
    pub fn observe(&mut self, hop: usize, code: u16, location: Option<&str>, url: &str) {
        let location = location.filter(|s| s.len() <= 2048).map(str::to_owned);
        if hop == 0 {
            self.initial_status = Some(code);
            self.location = location.clone();
        }
        self.final_status = Some(code);
        self.last_location = location;
        self.redirect_followed = hop > 0;
        self.last_response_url = Some(url.to_owned());
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct DocumentMetadata {
    pub title: Option<String>,
    pub language: Option<String>,
    pub author: Option<String>,
    pub published_at: Option<String>,
    pub media_type: Option<String>,
    pub content_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DocumentPage {
    /// One explicitly scoped table, retained separately from verified evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unverified_table: Option<DocumentTable>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disambiguation: bool,
    /// Visible label/value pairs from this page, never verified by the label alone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unverified_fields: Vec<DocumentField>,
    pub original_url: String,
    pub final_url: Option<String>,
    /// Same-origin HTML canonical declaration; unverified, never fetched automatically.
    pub declared_canonical_url: Option<String>,
    pub normalized_url: Option<String>,
    pub metadata: DocumentMetadata,
    pub http: DocumentHttp,
    pub content: Option<String>,
    pub content_format: Option<String>,
    pub links: Vec<ExtractedLink>,
    pub structured_data: Vec<serde_json::Value>,
    pub evidence: Vec<DocumentEvidence>,
    /// Visible passages that did not establish the requested venue and locality.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unverified_excerpts: Vec<UnverifiedDocumentExcerpt>,
    /// In-process only. Never reconstructed from a flattened output or external JSON.
    #[serde(skip)]
    #[schemars(skip)]
    pub local_blocks: Vec<DocumentLocalBlock>,
    /// Visible table caption, row label and value. Never passed to the citation verifier.
    #[serde(skip)]
    #[schemars(skip)]
    pub captioned_rows: Vec<(String, String, String)>,
    /// Lexical observations only. Neither implies a verified location.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place_mentions: Option<PlaceMentions>,
    /// Present for a page read with both a name and a locality.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place_signals: Option<PlaceSignals>,
    pub reason: Option<DocumentReason>,
    pub render: DocumentRender,
    pub cached: bool,
    pub truncated: bool,
    pub latency_ms: u64,
    pub timings: DocumentPageTimings,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DocumentTable {
    pub url: String,
    pub table: usize,
    pub heading: String,
    /// Row zero denotes the table caption.
    pub heading_row: usize,
    /// Optional geography subsection represented by its label and visible row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<(usize, String)>,
    pub rows: Vec<DocumentTableRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DocumentTableRow {
    pub row: usize,
    pub label: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DocumentField {
    pub url: String,
    pub label: String,
    pub value: String,
    pub element: String,
}

/// How the requested name appears in a title or heading.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NameMatch {
    /// A whole title segment is the requested name.
    Exact,
    /// The name appears inside a longer title.
    Contained,
    Absent,
}

/// Literal observations to help the caller judge the passages of this page.
/// They are facts about its text, never conclusions, and verify nothing.
/// Quotes are exact visible text, without link targets or emphasis.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct PlaceSignals {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name_in_title: Option<NameMatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name_in_h1: Option<NameMatch>,
    /// First visible H1, only when it is not exactly the requested name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub h1: Option<String>,
    /// Text naming the requested municipality. Empty: the read text never names it.
    pub locality_text: Vec<String>,
    /// Text stating a place without naming the requested municipality. It can
    /// be another town, a district or the place of something else.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub other_place_text: Vec<String>,
    /// Text with a word for moving, closing or ending. It can be about something else.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub change_text: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PlaceMentions {
    pub entity_in_title: bool,
    pub entity_in_body: bool,
    pub locality_in_title: bool,
    pub locality_in_body: bool,
}

impl DocumentPage {
    pub fn empty(original_url: &str) -> Self {
        Self {
            unverified_table: None,
            disambiguation: false,
            unverified_fields: Vec::new(),
            original_url: original_url.to_owned(),
            final_url: None,
            declared_canonical_url: None,
            normalized_url: None,
            metadata: DocumentMetadata::default(),
            http: DocumentHttp::default(),
            content: None,
            content_format: None,
            links: Vec::new(),
            structured_data: Vec::new(),
            evidence: Vec::new(),
            unverified_excerpts: Vec::new(),
            local_blocks: Vec::new(),
            captioned_rows: Vec::new(),
            place_mentions: None,
            place_signals: None,
            reason: None,
            render: DocumentRender::NotUsed,
            cached: false,
            truncated: false,
            latency_ms: 0,
            timings: DocumentPageTimings::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DocumentRender {
    NotUsed,
    Disabled,
    Failed,
    Chromium,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct DocumentTimings {
    pub search_ms: Option<u64>,
    pub search_cached: Option<bool>,
    pub indexes_ms: Option<u64>,
    /// From request start; candidate excerpt is ready internally, not streamed.
    pub first_evidence_ready_ms: Option<u64>,
    /// Independently timed, if an attributable structured place record was available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_structured_ready_ms: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct DocumentPageTimings {
    pub queue_ms: Option<u64>,
    /// Includes DNS, robots, pacing and HTTP. On a cache hit, robots policy only.
    pub http_ms: Option<u64>,
    pub extraction_ms: Option<u64>,
    pub render_ms: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct DocumentLocalBlock {
    pub heading: Option<String>,
    pub paragraphs: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct UnverifiedDocumentExcerpt {
    pub excerpt: DocumentEvidence,
    pub reason: DocumentReason,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DocumentEvidence {
    pub facet: String,
    pub url: String,
    /// An excerpt of extracted text, not an independently verified claim.
    pub excerpt: String,
    pub heading: Option<String>,
    /// Extracted a venue, street and municipality together from one visible HTML contact block.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub contact_block: bool,
    /// Explicit placement or a bounded visible heading used to attribute this excerpt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_anchor: Option<String>,
    /// One-based PDF page when embedded text was decoded page by page.
    pub page: Option<u32>,
}
