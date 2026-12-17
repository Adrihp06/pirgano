//! Use the streaming path so a previous search cache hit cannot mask an outage.
use crate::config_cmd;
use pirgano_core::{PirganoConfig, SearchRequest};
use pirgano_retrieval::ResearchEngine;
use serde_json::json;
use std::path::Path;

pub async fn run(
    engine: &ResearchEngine,
    cfg: &PirganoConfig,
    path: Option<&Path>,
    offline: bool,
    json: bool,
) -> anyhow::Result<()> {
    let search = engine.search_engine();
    let names = search.available_providers();
    let active: Vec<_> = names.iter().map(|n| n.to_string()).collect();
    let status = config_cmd::status(cfg, path, &active);
    let persistent = pirgano_fetch::CacheStore::open(&status.paths.cache_dir).is_ok();
    let mut checks = Vec::new();
    let mut warnings = status.next_steps;
    let models = pirgano_retrieval::semantic::model_status(&cfg.retrieval);
    for name in ["static_embed", "neural"] {
        let model = &models[name];
        if model["configured"] == true {
            if model["compiled"] == false {
                warnings.push(format!("Configured {name} is disabled in this build."));
            } else if model["files_present"] == false {
                warnings.push(format!(
                    "Missing local files for {name}. Check the model directory and runtime."
                ));
            }
        }
    }
    if !persistent {
        warnings.push("Disk cache unavailable. Check cache directory permissions.".into());
    }
    if path.is_some_and(|p| !p.is_file()) {
        anyhow::bail!("Requested configuration file is missing")
    }
    let targets: Vec<_> = [
        "ourrs",
        "wikipedia",
        "crossref",
        "doaj",
        "clinicaltrials",
        "datacite",
        "europepmc",
    ]
    .into_iter()
    .filter(|n| names.contains(n))
    .collect();
    if !offline && !targets.is_empty() {
        let request: SearchRequest = serde_json::from_value(
            json!({"queries":["asthma"],"providers":targets,"max_results":1,"time_budget_ms":4000}),
        )?;
        let (mut rx, _, _) = search.search_streaming(&request);
        while let Some(b) = rx.recv().await {
            checks.push((b.provider, b.stat.status, b.stat.latency_ms));
        }
        for name in &targets {
            if !checks.iter().any(|(n, _, _)| n == name) {
                checks.push((name.to_string(), "deadline".to_string(), 4000));
            }
        }
        checks.sort();
    } else if !offline {
        warnings.push("No supported connectivity probes enabled.".into());
    }
    let ok =
        (!active.is_empty()) && (checks.is_empty() || checks.iter().any(|(_, s, _)| s == "ok"));
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(
                &json!({"ok":ok,"version":status.version,"paths":status.paths,"active":active,"disk_cache":persistent,"offline":offline,"local_reranking":models,"checks":checks.iter().map(|(p,s,t)|json!({"provider":p,"status":s,"latency_ms":t})).collect::<Vec<_>>(),"warnings":warnings})
            )?
        );
    } else {
        println!(
            "Pirgano {} | {} registered providers",
            status.version,
            active.len()
        );
        println!(
            "Config: {}",
            status
                .paths
                .config_file
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "built-in defaults".into())
        );
        println!(
            "Disk cache: {} ({})",
            status.paths.cache_dir.display(),
            if persistent { "ok" } else { "unavailable" }
        );
        for name in ["static_embed", "neural"] {
            println!(
                "{name} | compiled {} | configured {} | files present {}",
                models[name]["compiled"], models[name]["configured"], models[name]["files_present"]
            );
        }
        if offline {
            println!("Network checks skipped");
        }
        for (p, s, t) in checks {
            println!("{p}: {s} ({t} ms)");
        }
        for warning in warnings {
            println!("{warning}");
        }
    }
    anyhow::ensure!(ok, "No active providers or all connectivity probes failed");
    Ok(())
}
