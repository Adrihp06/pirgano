//! `krill config`: what this install has, what can be configured and where.

use krill_core::KrillConfig;
use krill_core::inventory::{self, ConfigPaths, KeyNeed, ProviderStatus};
use serde::Serialize;

/// The annotated reference config, shipped inside the binary.
pub const EXAMPLE: &str = include_str!("../../../config.example.toml");

#[derive(Serialize, schemars::JsonSchema)]
pub struct Status {
    pub version: &'static str,
    pub paths: ConfigPaths,
    pub providers: Vec<ProviderStatus>,
    /// Active providers outside the built-in list (HTTP plugins from the config).
    pub other_active: Vec<String>,
    /// Short next steps, empty when nothing important is missing.
    pub next_steps: Vec<String>,
}

/// Status of this install. `registered` is the provider list the search engine actually built;
/// it decides `active`, the inventory adds keys and how to enable.
pub fn status(
    cfg: &KrillConfig,
    explicit: Option<&std::path::Path>,
    registered: &[String],
) -> Status {
    let mut providers = inventory::providers(cfg);
    for p in &mut providers {
        p.active = registered.iter().any(|r| r == p.name);
    }
    let other_active: Vec<String> = registered
        .iter()
        .filter(|r| !providers.iter().any(|p| p.name == r.as_str()))
        .cloned()
        .collect();
    let mut next_steps = Vec::new();
    if providers.iter().any(|p| p.name == "ourrs" && !p.active) {
        next_steps.push(
            "Add the free OURRS key (the main web source): run `krill setup`. Without it general web search falls back to Wikipedia/Wikidata and a few niche sources.".to_string(),
        );
    }
    if providers.iter().any(|p| p.name == "bluesky" && !p.active) {
        next_steps.push(
            "Optional: a free Bluesky app password adds news and linked articles (`krill setup`)."
                .to_string(),
        );
    }
    Status {
        version: env!("CARGO_PKG_VERSION"),
        paths: ConfigPaths::resolve(cfg, explicit),
        providers,
        other_active,
        next_steps,
    }
}

pub fn print_status(s: &Status) {
    println!("Krill {}", s.version);
    println!();
    match &s.paths.config_file {
        Some(p) => println!("Config file : {}", p.display()),
        None => println!(
            "Config file : none, using built-in defaults (create one at {})",
            s.paths
                .default_config_file
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "?".into())
        ),
    }
    if let Some(d) = &s.paths.secrets_dir {
        println!("Keys dir    : {}", d.display());
    }
    println!("Cache dir   : {}", s.paths.cache_dir.display());
    println!();
    let on: Vec<&ProviderStatus> = s.providers.iter().filter(|p| p.active).collect();
    let off: Vec<&ProviderStatus> = s.providers.iter().filter(|p| !p.active).collect();
    println!("Active providers ({}):", on.len());
    for p in &on {
        let key = match (p.key, p.key_set) {
            (KeyNeed::None, _) => "",
            (_, true) => "  [key set]",
            (KeyNeed::Optional, false) => "  [no key: lower quota]",
            (KeyNeed::Required, false) => "",
        };
        println!("  {:<14} {}{key}", p.name, p.what);
    }
    if !s.other_active.is_empty() {
        println!("  plus plugins: {}", s.other_active.join(", "));
    }
    println!();
    println!("Off ({}):", off.len());
    for p in &off {
        println!("  {:<14} {}", p.name, p.what);
        if !p.how_to_enable.is_empty() {
            println!("  {:<14} -> {}", "", p.how_to_enable);
        }
    }
    if !s.next_steps.is_empty() {
        println!();
        println!("Next steps:");
        for n in &s.next_steps {
            println!("  - {n}");
        }
    }
    println!();
    println!(
        "More: `krill config show` (effective settings), `krill config defaults` (every setting),"
    );
    println!("      `krill config example` (annotated reference), `krill config path`.");
}

/// Effective settings as TOML. Secrets are never serialized.
pub fn show(cfg: &KrillConfig) -> String {
    toml::to_string_pretty(cfg).unwrap_or_else(|e| format!("# could not render config: {e}\n"))
}

/// Every setting with its default value.
pub fn defaults() -> String {
    show(&KrillConfig::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every key in config.example.toml must exist in the real config, or a typo there would be
    /// silently ignored by whoever copies it.
    #[test]
    fn example_only_uses_real_settings() {
        let example: toml::Value = toml::from_str(EXAMPLE).expect("example parses as TOML");
        let parsed: KrillConfig = toml::from_str(EXAMPLE).expect("example parses as config");
        let full: toml::Value = toml::from_str(&show(&parsed)).unwrap();
        let mut unknown = Vec::new();
        check(&example, &full, String::new(), &mut unknown);
        assert!(
            unknown.is_empty(),
            "keys in config.example.toml that Krill does not read: {unknown:?}"
        );
    }

    /// The example says every value shown is the default: keep that true.
    #[test]
    fn example_values_are_the_defaults() {
        let example: toml::Value = toml::from_str(EXAMPLE).unwrap();
        let defaults: toml::Value = toml::from_str(&defaults()).unwrap();
        let mut diff = Vec::new();
        same(&example, &defaults, String::new(), &mut diff);
        assert!(
            diff.is_empty(),
            "config.example.toml values that are not the defaults: {diff:?}"
        );
    }

    fn same(ex: &toml::Value, d: &toml::Value, path: String, out: &mut Vec<String>) {
        let (toml::Value::Table(ex), toml::Value::Table(d)) = (ex, d) else {
            return;
        };
        for (k, v) in ex {
            let p = if path.is_empty() {
                k.clone()
            } else {
                format!("{path}.{k}")
            };
            match (v, d.get(k)) {
                (toml::Value::Table(_), Some(dv)) => same(v, dv, p, out),
                (toml::Value::Table(_), None) => {}
                (_, Some(dv)) if dv == v => {}
                _ => out.push(p),
            }
        }
    }

    fn check(ex: &toml::Value, real: &toml::Value, path: String, out: &mut Vec<String>) {
        let (toml::Value::Table(ex), toml::Value::Table(real)) = (ex, real) else {
            return;
        };
        for (k, v) in ex {
            let p = if path.is_empty() {
                k.clone()
            } else {
                format!("{path}.{k}")
            };
            match real.get(k) {
                None if !is_secret_or_map_entry(&p) => out.push(p),
                None => {}
                Some(r) => check(v, r, p, out),
            }
        }
    }

    /// Secrets are read but never serialized.
    fn is_secret_or_map_entry(p: &str) -> bool {
        p.ends_with("api_key") || p.ends_with("app_password")
    }

    #[test]
    fn status_marks_only_registered_providers_active() {
        let cfg = KrillConfig::default();
        let s = status(&cfg, None, &["wikipedia".to_string()]);
        assert!(
            s.providers
                .iter()
                .find(|p| p.name == "wikipedia")
                .unwrap()
                .active
        );
        assert!(!s.providers.iter().find(|p| p.name == "osm").unwrap().active);
        assert!(s.next_steps.iter().any(|n| n.contains("OURRS")));
    }
}
