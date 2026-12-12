use anyhow::Result;
use pirgano_fetch::Fetcher;
use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Discovery {
    pub url: String,
    /// Maximum listing pages, 1..=20
    pub pages: Option<usize>,
    /// Maximum records per collection, 1..=200
    pub limit: Option<usize>,
}
impl Discovery {
    pub async fn run(self, fetcher: &Fetcher) -> Result<serde_json::Value> {
        crate::auto::run(
            fetcher,
            &self.url,
            self.pages.unwrap_or(1),
            self.limit.unwrap_or(25),
        )
        .await
    }
}
