//! `pirgano config`: what this install has, what can be configured and where.

use pirgano_core::PirganoConfig;
use pirgano_core::inventory::{self, ConfigPaths, KeyNeed, ProviderStatus};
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
    /// Effective Bing Images market for this process (`[providers.web_images] market` or env).
    pub web_images_market: String,
    /// Short next steps, empty when nothing important is missing.
    pub next_steps: Vec<String>,
}

/// Status of this install. `registered` is the provider list the search engine actually built;
/// it decides `active`, the inventory adds keys and how to enable.
pub fn status(
    cfg: &PirganoConfig,
    explicit: Option<&std::path::Path>,
    registered: &[String],
) -> Status {
    let mut providers = inventory::providers(cfg);
    for p in &mut providers {
        p.active = if p.name == "web_images" {
            cfg.providers.web_images.enabled && cfg!(feature = "web-images")
        } else {
            registered.iter().any(|r| r == p.name)
        };
    }
    let other_active: Vec<String> = registered
        .iter()
        .filter(|r| !providers.iter().any(|p| p.name == r.as_str()))
        .cloned()
        .collect();
    let mut next_steps = Vec::new();
    if cfg.general.keyless {
        next_steps.push("Keyless mode is on. Saved provider credentials are ignored.".into());
    }
    if !cfg.general.keyless && providers.iter().any(|p| p.name == "ourrs" && !p.active) {
        next_steps.push(
            "Add the free OURRS key (the main web source): run `pirgano setup`. Without it general web search falls back to Wikipedia/Wikidata and a few niche sources.".to_string(),
        );
    }
    if !cfg.general.keyless && providers.iter().any(|p| p.name == "bluesky" && !p.active) {
        next_steps.push(
            "Optional: a free Bluesky app password adds news and linked articles (`pirgano setup`)."
                .to_string(),
        );
    }
    Status {
        version: env!("CARGO_PKG_VERSION"),
        paths: ConfigPaths::resolve(cfg, explicit),
        providers,
        other_active,
        web_images_market: cfg.providers.web_images.market.clone(),
        next_steps,
    }
}

pub fn print_status(s: &Status) {
    println!("Pirgano {}", s.version);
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
    println!("Bing market : {}", s.web_images_market);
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
        "More: `pirgano config show` (effective settings), `pirgano config defaults` (every setting),"
    );
    println!("      `pirgano config example` (annotated reference), `pirgano config path`.");
}

/// Effective settings as TOML. Secrets are never serialized.
pub fn show(cfg: &PirganoConfig) -> String {
    toml::to_string_pretty(cfg).unwrap_or_else(|e| format!("# could not render config: {e}\n"))
}

/// Every setting with its default value.
pub fn defaults() -> String {
    show(&PirganoConfig::default())
}

/// The config table that holds a provider's `enabled` switch. Accepts `web-engines` and
/// `web-images` for the add-ons and the engine names (`duckduckgo`, `mwmbl`...) for web engines.
fn provider_table(provider: &str) -> Option<Vec<String>> {
    let name = provider.trim().to_ascii_lowercase().replace('-', "_");
    if name == "keyless" {
        return Some(vec!["general".into()]);
    }
    let defaults: toml::Value = toml::from_str(&defaults()).ok()?;
    let providers = defaults.get("providers")?;
    let has_switch = |t: Option<&toml::Value>| t.and_then(|t| t.get("enabled")).is_some();
    if has_switch(providers.get(&name)) {
        return Some(vec!["providers".into(), name]);
    }
    if has_switch(providers.get("web_engines").and_then(|w| w.get(&name))) {
        return Some(vec!["providers".into(), "web_engines".into(), name]);
    }
    None
}

/// Sets `enabled` for one provider in the config file (the `-c` path, `$PIRGANO_CONFIG` or the
/// default file), creating the file if needed and keeping its comments. Returns the file path.
pub fn set_enabled(
    config: Option<&std::path::Path>,
    provider: &str,
    on: bool,
) -> anyhow::Result<std::path::PathBuf> {
    let Some(table) = provider_table(provider) else {
        anyhow::bail!(
            "unknown provider `{provider}`; `pirgano config` lists them (use `web-engines` or `web-images` for the add-ons)"
        );
    };
    let path = config
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var("PIRGANO_CONFIG").ok().map(Into::into))
        .or_else(PirganoConfig::default_config_file)
        .ok_or_else(|| anyhow::anyhow!("no config dir on this system; pass -c <file>"))?;
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(anyhow::anyhow!("reading {}: {e}", path.display())),
    };
    let mut doc: toml_edit::DocumentMut = raw
        .parse()
        .map_err(|e| anyhow::anyhow!("parsing {}: {e}", path.display()))?;
    let mut item = doc.as_item_mut();
    for key in &table {
        let t = item
            .as_table_like_mut()
            .ok_or_else(|| anyhow::anyhow!("`{key}` in {} is not a table", path.display()))?;
        if t.get(key).is_none() {
            let mut new = toml_edit::Table::new();
            new.set_implicit(true);
            t.insert(key, toml_edit::Item::Table(new));
        }
        item = t.get_mut(key).expect("inserted above");
    }
    item[if provider.trim().eq_ignore_ascii_case("keyless") {
        "keyless"
    } else {
        "enabled"
    }] = toml_edit::value(on);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, doc.to_string())?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_enabled_writes_the_right_table_and_keeps_comments() {
        let dir = std::env::temp_dir().join(format!("pirgano-cfg-{}", std::process::id()));
        let file = dir.join("config.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            &file,
            "# mine\n[providers.bluesky]\nenabled = true # keep\n",
        )
        .unwrap();

        set_enabled(Some(&file), "web-engines", true).unwrap();
        set_enabled(Some(&file), "seznam", true).unwrap();
        set_enabled(Some(&file), "bluesky", false).unwrap();
        set_enabled(Some(&file), "web-images", true).unwrap();
        let raw = std::fs::read_to_string(&file).unwrap();
        assert!(raw.contains("# mine"), "{raw}");
        let cfg: PirganoConfig = toml::from_str(&raw).unwrap();
        assert!(cfg.providers.web_engines.enabled);
        assert!(cfg.providers.web_engines.seznam.enabled);
        assert!(!cfg.providers.bluesky.enabled);
        assert!(cfg.providers.web_images.enabled);
        set_enabled(Some(&file), "web_images", false).unwrap();
        let cfg: PirganoConfig = toml::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert!(!cfg.providers.web_images.enabled);

        assert!(set_enabled(Some(&file), "nope", true).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Every key in config.example.toml must exist in the real config, or a typo there would be
    /// silently ignored by whoever copies it.
    #[test]
    fn example_only_uses_real_settings() {
        let example: toml::Value = toml::from_str(EXAMPLE).expect("example parses as TOML");
        let parsed: PirganoConfig = toml::from_str(EXAMPLE).expect("example parses as config");
        let full: toml::Value = toml::from_str(&show(&parsed)).unwrap();
        let mut unknown = Vec::new();
        check(&example, &full, String::new(), &mut unknown);
        assert!(
            unknown.is_empty(),
            "keys in config.example.toml that Pirgano does not read: {unknown:?}"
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
        let cfg = PirganoConfig::default();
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
        let web_images = s.providers.iter().find(|p| p.name == "web_images").unwrap();
        assert!(!web_images.active);
        let mut cfg = PirganoConfig::default();
        cfg.providers.web_images.enabled = true;
        cfg.providers.web_images.market = "es-ES".into();
        let enabled = status(&cfg, None, &[]);
        assert_eq!(enabled.web_images_market, "es-ES");
        assert!(show(&cfg).contains("market = \"es-ES\""));
        let web_images = enabled
            .providers
            .iter()
            .find(|p| p.name == "web_images")
            .unwrap();
        assert_eq!(web_images.active, cfg!(feature = "web-images"));
    }
}
