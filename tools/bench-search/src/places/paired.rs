//! Metadata and paired scoring for independent place quality captures.
use super::{PlacesQualityOptions, audit, quality_report};
use crate::agents::executable_hash;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Protocol {
    version: u8,
    sample_json_sha256: String,
    n: usize,
    collector_sha256: String,
    keyless: bool,
    web_engines: bool,
    batch: bool,
    typed: bool,
    interval_secs: f64,
    timeout_secs: f64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Capture {
    protocol: Protocol,
    started: String,
    executable_sha256: String,
    rows_sha256: String,
}

fn sidecar(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".meta.json");
    PathBuf::from(name)
}

pub(super) fn sample_hash(places: &[Value]) -> Result<String, String> {
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(places).map_err(|e| e.to_string())?)
    ))
}

impl Capture {
    pub(super) fn start(
        opts: &PlacesQualityOptions,
        places: &[Value],
    ) -> Result<Option<Self>, String> {
        if sidecar(&opts.out).try_exists().map_err(|e| e.to_string())? {
            return Err("choose a new path, capture metadata already exists".into());
        }
        if opts.engines != "pirgano" {
            return Ok(None);
        }
        let collector = std::env::current_exe().map_err(|e| e.to_string())?;
        Ok(Some(Self {
            protocol: Protocol {
                version: 1,
                n: places.len(),
                sample_json_sha256: sample_hash(places)?,
                collector_sha256: executable_hash(
                    collector.to_str().ok_or("invalid executable path")?,
                )
                .map_err(|e| e.to_string())?,
                keyless: true,
                web_engines: opts.web_engines,
                batch: opts.batch,
                typed: opts.typed,
                interval_secs: opts.interval,
                timeout_secs: opts.timeout,
            },
            started: chrono::Utc::now().to_rfc3339(),
            executable_sha256: executable_hash(&opts.bin).map_err(|e| e.to_string())?,
            rows_sha256: String::new(),
        }))
    }

    pub(super) fn finish(mut self, opts: &PlacesQualityOptions) -> Result<(), String> {
        if executable_hash(&opts.bin).map_err(|e| e.to_string())? != self.executable_sha256 {
            return Err("executable changed during collection".into());
        }
        let mut rows = fs::File::open(&opts.out).map_err(|e| e.to_string())?;
        let mut digest = Sha256::new();
        std::io::copy(&mut rows, &mut digest).map_err(|e| e.to_string())?;
        self.rows_sha256 = format!("{:x}", digest.finalize());
        let destination = fs::File::create_new(sidecar(&opts.out)).map_err(|e| e.to_string())?;
        serde_json::to_writer_pretty(destination, &self).map_err(|e| e.to_string())
    }

    fn read(path: &Path, report: &Value) -> Result<Option<Self>, String> {
        let file = match fs::File::open(sidecar(path)) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.to_string()),
        };
        let cap: Self = serde_json::from_reader(file).map_err(|_| "invalid quality metadata")?;
        let hash = |v: &str| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit());
        let p = &cap.protocol;
        if chrono::DateTime::parse_from_rfc3339(&cap.started).is_err()
            || p.version != 1
            || !p.keyless
            || p.n == 0
            || p.interval_secs < 0.
            || p.timeout_secs <= 0.
            || !hash(&p.collector_sha256)
            || !hash(&cap.executable_sha256)
            || report["n"] != p.n
            || report["audit"]["sample_json_sha256"] != p.sample_json_sha256
            || report["audit"]["rows_sha256"] != cap.rows_sha256
        {
            return Err("place sample or rows do not match capture metadata".into());
        }
        Ok(Some(cap))
    }
}

fn compare(a: &audit::Audit, b: &audit::Audit) -> Result<Value, String> {
    if a.rows.len() != b.rows.len() {
        return Err("different place counts".into());
    }
    let mut signals = json!({});
    for (i, key) in audit::SIGNALS.into_iter().enumerate() {
        let (mut both, mut before, mut after, mut neither) = (0usize, 0usize, 0usize, 0usize);
        for (old, new) in a.rows.iter().zip(&b.rows) {
            match (old[i], new[i]) {
                (Some(true), Some(true)) => both += 1,
                (Some(true), Some(false)) => before += 1,
                (Some(false), Some(true)) => after += 1,
                (Some(false), Some(false)) => neither += 1,
                (None, None) => {}
                _ => return Err("place labels changed".into()),
            }
        }
        signals[key] = json!({"n":both+before+after+neither,"both":both,"baseline_only":before,
            "candidate_only":after,"neither":neither});
    }
    Ok(signals)
}

pub(super) fn report(
    places: &[Value],
    path: &Path,
    baseline: Option<&Path>,
) -> Result<Value, String> {
    let mut current = audit::Audit::default();
    let mut report = quality_report(places, path, Some(&mut current))?;
    let capture = Capture::read(path, &report)?;
    if let Some(previous) = baseline {
        let mut old = audit::Audit::default();
        let other = quality_report(places, previous, Some(&mut old))?;
        let source =
            Capture::read(previous, &other)?.ok_or("baseline requires capture metadata")?;
        let target = capture
            .as_ref()
            .ok_or("candidate requires capture metadata")?;
        if source.protocol != target.protocol {
            return Err("different sample, collector or collection settings".into());
        }
        if source.started == target.started {
            return Err("expected two independent captures".into());
        }
        report["comparison"] = json!({"baseline":source,"signals":compare(&old,&current)?});
    }
    if let Some(capture) = capture {
        report["audit"]["capture"] = json!(capture);
    }
    Ok(report)
}
