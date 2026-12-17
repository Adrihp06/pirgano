use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Hit {
    pub title: String,
    pub url: String,
    pub snippet: String,
    #[serde(default)]
    pub date: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Fetched {
    /// Final page URL when the tool reports it, otherwise the requested URL.
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_url: Option<String>,
    pub text: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recording_truncated: bool,
}

impl Fetched {
    pub fn new(requested: &str, returned: Option<&str>, text: String) -> Self {
        let url = returned
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(requested);
        Self {
            url: url.to_string(),
            requested_url: (url != requested).then(|| requested.to_string()),
            text,
            recording_truncated: false,
        }
    }

    pub fn limit_recording(&mut self, max_chars: usize) {
        if let Some((end, _)) = self.text.char_indices().nth(max_chars) {
            self.text.truncate(end);
            self.recording_truncated = true;
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct EvidenceAt {
    pub via: String,
    pub url: String,
    /// One-based position in results (snippet) or fetched (page).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_index: Option<usize>,
    pub s: f64,
    pub calls: u64,
    pub tokens: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct PageUsage {
    pub focused: bool,
    pub tokens: usize,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Inline {
    pub response_bytes: usize,
    pub returned_pages: usize,
    pub unfocused_pages: usize,
    /// Ordered measurements also cover excluded bodies, without retaining their text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_usage: Option<Vec<PageUsage>>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Row {
    pub qid: String,
    pub engine: String,
    pub date: String,
    pub calls: u64,
    pub tokens: u64,
    pub time_s: f64,
    pub results: Vec<Hit>,
    pub fetched: Vec<Fetched>,
    pub errors: Vec<String>,
    /// None for older runs or engines without structured coverage warnings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warnings: Option<Vec<String>>,
    pub evidence_at: Option<EvidenceAt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline: Option<Inline>,
}

impl Row {
    pub fn to_value(&self) -> serde_json::Value {
        serde_json::to_value(self).expect("row serializes")
    }
}
