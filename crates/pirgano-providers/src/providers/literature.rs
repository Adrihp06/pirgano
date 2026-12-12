//! Keyless, independently opt-in academic indexes. Only canonical record links are emitted.
use super::{ProviderQuery, RawHit, SearchProvider};
use crate::query_utils::clean_query;
use async_trait::async_trait;
use chrono::NaiveDate;
use pirgano_core::{PirganoError, Result, config::ProvidersConfig};
use reqwest::Client;
use serde_json::Value;
use std::sync::Arc;

#[derive(Clone, Copy)]
enum Index {
    Doaj,
    Trials,
    Data,
    Europe,
}
use Index::*;

struct Literature {
    client: Client,
    index: Index,
}

pub fn enabled(cfg: &ProvidersConfig, client: &Client) -> Vec<Arc<dyn SearchProvider>> {
    [
        (Doaj, cfg.doaj.enabled),
        (Trials, cfg.clinicaltrials.enabled),
        (Data, cfg.datacite.enabled),
        (Europe, cfg.europepmc.enabled),
    ]
    .into_iter()
    .filter(|(_, on)| *on)
    .map(|(index, _)| {
        Arc::new(Literature {
            client: client.clone(),
            index,
        }) as Arc<dyn SearchProvider>
    })
    .collect()
}

#[async_trait]
impl SearchProvider for Literature {
    fn name(&self) -> &'static str {
        match self.index {
            Doaj => "doaj",
            Trials => "clinicaltrials",
            Data => "datacite",
            Europe => "europepmc",
        }
    }
    async fn search(&self, q: &ProviderQuery) -> Result<Vec<RawHit>> {
        let query = clean_query(&q.query);
        if query.is_empty() || matches!(query.as_str(), "." | "..") {
            return Ok(vec![]);
        }
        let size = q.limit.clamp(1, 8).to_string();
        let (req, path) = match self.index {
            Doaj => {
                let mut url = url::Url::parse("https://doaj.org/api/search/articles/").unwrap();
                url.path_segments_mut().unwrap().pop_if_empty().push(&query);
                (
                    self.client.get(url).query(&[("pageSize", &size)]),
                    "/results",
                )
            }
            Trials => (
                self.client
                    .get("https://clinicaltrials.gov/api/v2/studies")
                    .query(&[
                        ("query.term", query.as_str()),
                        ("pageSize", &size),
                        (
                            "fields",
                            "NCTId,BriefTitle,BriefSummary,OverallStatus,StudyFirstPostDate",
                        ),
                    ]),
                "/studies",
            ),
            Data => (
                self.client.get("https://api.datacite.org/dois").query(&[
                    ("query", query.as_str()),
                    ("page[size]", &size),
                    ("resource-type-id", "dataset"),
                ]),
                "/data",
            ),
            Europe => (
                self.client
                    .get("https://www.ebi.ac.uk/europepmc/webservices/rest/search")
                    .query(&[
                        ("query", query.as_str()),
                        ("format", "json"),
                        ("pageSize", &size),
                    ]),
                "/resultList/result",
            ),
        };
        let err = |e: reqwest::Error| PirganoError::Provider {
            provider: self.name().into(),
            message: e.without_url().to_string(),
        };
        let body = req
            .send()
            .await
            .map_err(err)?
            .error_for_status()
            .map_err(err)?
            .json::<Value>()
            .await
            .map_err(err)?;
        let items = body
            .pointer(path)
            .and_then(Value::as_array)
            .ok_or_else(|| PirganoError::Provider {
                provider: self.name().into(),
                message: "missing record list".into(),
            })?;
        Ok(items
            .iter()
            .filter_map(|v| record(self.index, v))
            .take(q.limit)
            .collect())
    }
}
fn record(index: Index, v: &Value) -> Option<RawHit> {
    let field = |p: &str| {
        v.pointer(p)?
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let id =
        |p: &str| field(p).filter(|s| s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'));
    let (url, title, snippet, date) = match index {
        Doaj => (
            format!("https://doaj.org/article/{}", id("/id")?),
            field("/bibjson/title")?,
            field("/bibjson/abstract")
                .or_else(|| field("/bibjson/journal/title"))
                .unwrap_or("")
                .to_owned(),
            None,
        ),
        Trials => {
            let nct = id("/protocolSection/identificationModule/nctId")?;
            if !nct.starts_with("NCT") {
                return None;
            }
            (
                format!("https://clinicaltrials.gov/study/{nct}"),
                field("/protocolSection/identificationModule/briefTitle")?,
                format!(
                    "{} {}",
                    field("/protocolSection/statusModule/overallStatus").unwrap_or(""),
                    field("/protocolSection/descriptionModule/briefSummary").unwrap_or("")
                ),
                field("/protocolSection/statusModule/studyFirstPostDateStruct/date"),
            )
        }
        Data => {
            let doi = field("/id")?;
            if !doi.starts_with("10.") || !doi.contains('/') {
                return None;
            }
            let mut url = url::Url::parse("https://doi.org/").ok()?;
            url.set_path(doi);
            (
                url.to_string(),
                field("/attributes/titles/0/title")?,
                field("/attributes/descriptions/0/description")
                    .or_else(|| field("/attributes/publisher"))
                    .unwrap_or("")
                    .to_owned(),
                field("/attributes/published"),
            )
        }
        Europe => (
            format!(
                "https://europepmc.org/article/{}/{}",
                id("/source")?,
                id("/id")?
            ),
            field("/title")?,
            format!(
                "{} {}",
                field("/journalTitle").unwrap_or(""),
                field("/authorString").unwrap_or("")
            ),
            field("/firstPublicationDate"),
        ),
    };
    // Do not invent a month/day for records with only a publication year.
    let published = date
        .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .map(|d| d.and_utc());
    Some(RawHit::simple(
        url,
        title.into(),
        snippet.trim().chars().take(400).collect(),
        published,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn maps_records_and_skips_missing_identifiers() {
        let cases = [
            (
                Doaj,
                json!({"id":"abc","bibjson":{"title":"Trial","year":"2020"}}),
                "doaj.org/article/abc",
            ),
            (
                Trials,
                json!({"protocolSection":{"identificationModule":{"nctId":"NCT123","briefTitle":"Trial"}}}),
                "clinicaltrials.gov/study/NCT123",
            ),
            (
                Data,
                json!({"id":"10.123/xyz","attributes":{"titles":[{"title":"Trial"}]}}),
                "doi.org/10.123/xyz",
            ),
            (
                Europe,
                json!({"source":"MED","id":"123","title":"Trial","firstPublicationDate":"2024-02-29"}),
                "europepmc.org/article/MED/123",
            ),
        ];
        for (index, data, url) in cases {
            let h = record(index, &data).unwrap();
            assert_eq!(h.url, format!("https://{url}"));
            assert_eq!(h.published_at.is_some(), matches!(index, Europe));
            assert!(record(index, &json!({})).is_none());
        }
    }
}
