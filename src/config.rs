use serde::Deserialize;
use std::collections::HashMap;

fn yes() -> bool {
    true
}
fn default_data_dir() -> String {
    "./data".into()
}
fn default_quota() -> u32 {
    500
}
fn default_backup_secs() -> u64 {
    60
}
fn default_search_model() -> String {
    "deepseek-flash".into()
}
fn default_search_limit() -> u32 {
    30
}
fn default_tz() -> i32 {
    0
}
fn default_fallback_tier() -> String {
    "casual".into()
}

#[derive(Deserialize, Clone)]
pub struct Provider {
    /// "openai" (OpenAI-compatible: DeepSeek, Cloudflare) or "anthropic"
    pub kind: String,
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default = "yes")]
    pub enabled: bool,
}

#[derive(Deserialize, Clone)]
pub struct Tier {
    pub provider: String,
    pub model: String,
    /// Output token budget; reasoning models spend part of it on thinking. See `Config::max_tokens`.
    #[serde(default)]
    pub max_tokens: Option<u32>,
}

/// DeepSeek's server-side web search (`deepseek_web_search`), used only after the user agrees.
#[derive(Deserialize, Clone)]
pub struct WebSearch {
    /// An "openai"-kind provider that is DeepSeek.
    pub provider: String,
    /// The docs name `deepseek-flash` for the web tools.
    #[serde(default = "default_search_model")]
    pub model: String,
    /// Searches per user per month; each one adds roughly 10k input tokens.
    #[serde(default = "default_search_limit")]
    pub monthly_limit: u32,
}

#[derive(Deserialize, Clone)]
pub struct Kv {
    pub account_id: String,
    pub namespace_id: String,
    pub api_token: String,
}

#[derive(Deserialize)]
pub struct Config {
    /// Optional Cloudflare KV backup; omit to run local-only.
    #[serde(default)]
    pub kv: Option<Kv>,
    /// Optional internet search; omit to never search.
    #[serde(default)]
    pub web_search: Option<WebSearch>,
    pub telegram_token: String,
    pub allowed_chat_ids: Vec<i64>,
    #[serde(default = "default_data_dir")]
    pub data_dir: String,
    #[serde(default = "default_quota")]
    pub monthly_quota: u32,
    /// Minimum seconds between KV uploads for one user (free tier allows ~1000 writes/day).
    #[serde(default = "default_backup_secs")]
    pub backup_interval_secs: u64,
    /// When a tier's provider errors out, retry once with this tier's provider (default: the
    /// free Cloudflare "casual" tier), as long as it is a different provider.
    #[serde(default = "default_fallback_tier")]
    pub fallback_tier: String,
    /// Offset from UTC in hours used to decide when the monthly quota resets (Vietnam: 7).
    #[serde(default = "default_tz")]
    pub timezone_offset_hours: i32,
    pub providers: HashMap<String, Provider>,
    pub tiers: HashMap<String, Tier>,
}

impl Config {
    pub fn load(path: &str) -> Result<Config, String> {
        let raw = std::fs::read_to_string(path).map_err(|e| format!("đọc {path}: {e}"))?;
        Config::parse(&raw).map_err(|e| format!("{path}: {e}"))
    }

    pub fn parse(raw: &str) -> Result<Config, String> {
        let cfg: Config = serde_json::from_str(raw).map_err(|e| format!("parse: {e}"))?;
        for (name, t) in &cfg.tiers {
            if !cfg.providers.contains_key(&t.provider) {
                return Err(format!(
                    "tier '{name}' dùng provider không tồn tại: {}",
                    t.provider
                ));
            }
        }
        for need in ["classify", "casual", "social", "technical", "research"] {
            if !cfg.tiers.contains_key(need) {
                return Err(format!("thiếu tier '{need}' trong config"));
            }
        }
        if let Some(ws) = &cfg.web_search {
            match cfg.providers.get(&ws.provider) {
                None => {
                    return Err(format!(
                        "web_search dùng provider không tồn tại: {}",
                        ws.provider
                    ))
                }
                Some(p) if p.kind != "openai" => {
                    return Err("web_search cần provider kiểu 'openai' (DeepSeek)".to_string())
                }
                Some(_) => {}
            }
        }
        if !cfg.tiers.contains_key(&cfg.fallback_tier) {
            return Err(format!(
                "fallback_tier '{}' không có trong tiers",
                cfg.fallback_tier
            ));
        }
        Ok(cfg)
    }

    /// Provider/model to retry with after `failed` errored for `tier`; None if there is no
    /// useful fallback (same tier, or it would hit the same provider again).
    pub fn fallback_for(&self, tier: &str, failed: &Provider) -> Option<(&Provider, &str)> {
        if tier == self.fallback_tier {
            return None;
        }
        let (p, m) = self.resolve(&self.fallback_tier);
        (p.base_url != failed.base_url).then_some((p, m))
    }

    /// Provider, model and monthly limit for web search; None if not configured or the provider
    /// is disabled.
    pub fn search_provider(&self) -> Option<(&Provider, &str, u32)> {
        let ws = self.web_search.as_ref()?;
        let p = self.providers.get(&ws.provider).filter(|p| p.enabled)?;
        Some((p, ws.model.as_str(), ws.monthly_limit))
    }

    /// Output token budget for a tier: the configured value, else a default sized for the tier
    /// (reasoning models need much more than the visible answer alone).
    pub fn max_tokens(&self, tier: &str) -> u32 {
        self.tiers[tier].max_tokens.unwrap_or(match tier {
            "classify" | "casual" => 1024,
            "technical" => 4096,
            "research" => 8192,
            _ => 2048,
        })
    }

    /// Resolve a tier; if its provider is disabled (e.g. Claude), fall back to 'social'.
    pub fn resolve(&self, tier: &str) -> (&Provider, &str) {
        let t = &self.tiers[tier];
        let p = &self.providers[&t.provider];
        if p.enabled {
            return (p, &t.model);
        }
        let f = &self.tiers["social"];
        (&self.providers[&f.provider], &f.model)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(extra: &str) -> String {
        format!(
            r#"{{"telegram_token":"t","allowed_chat_ids":[1],{extra}
            "providers":{{
              "cf":{{"kind":"openai","base_url":"https://cf.example","api_key":"k"}},
              "ds":{{"kind":"openai","base_url":"https://ds.example","api_key":"k"}},
              "claude":{{"kind":"anthropic","base_url":"https://an.example","enabled":false}}}},
            "tiers":{{
              "classify":{{"provider":"cf","model":"m"}},"casual":{{"provider":"cf","model":"m"}},
              "social":{{"provider":"ds","model":"m"}},"technical":{{"provider":"claude","model":"m"}},
              "research":{{"provider":"ds","model":"m"}}}}}}"#
        )
    }

    #[test]
    fn fallback_goes_to_other_provider_only() {
        let c = Config::parse(&sample("")).unwrap();
        let ds = &c.providers["ds"];
        let cf = &c.providers["cf"];
        // DeepSeek failed on 'social' -> retry on the free Cloudflare tier
        assert_eq!(
            c.fallback_for("social", ds).unwrap().0.base_url,
            "https://cf.example"
        );
        // the fallback tier itself, or a failure on the fallback provider, has no fallback
        assert!(c.fallback_for("casual", cf).is_none());
        assert!(c.fallback_for("social", cf).is_none());
    }

    #[test]
    fn disabled_provider_resolves_to_social_provider() {
        let c = Config::parse(&sample("")).unwrap();
        assert_eq!(c.resolve("technical").0.base_url, "https://ds.example");
    }

    #[test]
    fn max_tokens_defaults_per_tier_and_can_be_overridden() {
        let c = Config::parse(&sample("")).unwrap();
        assert!(c.max_tokens("research") > c.max_tokens("social"));
        assert!(c.max_tokens("social") > c.max_tokens("casual") / 2);
        let raw = sample("").replace(
            r#""casual":{"provider":"cf","model":"m"}"#,
            r#""casual":{"provider":"cf","model":"m","max_tokens":77}"#,
        );
        assert_eq!(Config::parse(&raw).unwrap().max_tokens("casual"), 77);
    }

    #[test]
    fn timezone_defaults_to_utc() {
        assert_eq!(Config::parse(&sample("")).unwrap().timezone_offset_hours, 0);
        let c = Config::parse(&sample(r#""timezone_offset_hours":7,"#)).unwrap();
        assert_eq!(c.timezone_offset_hours, 7);
    }

    #[test]
    fn web_search_is_optional_and_has_defaults() {
        let c = Config::parse(&sample("")).unwrap();
        assert!(c.search_provider().is_none());
        let c = Config::parse(&sample(r#""web_search":{"provider":"ds"},"#)).unwrap();
        let (p, model, limit) = c.search_provider().unwrap();
        assert_eq!(
            (p.base_url.as_str(), model, limit),
            ("https://ds.example", "deepseek-flash", 30)
        );
        let c = Config::parse(&sample(
            r#""web_search":{"provider":"ds","model":"m","monthly_limit":5},"#,
        ))
        .unwrap();
        assert_eq!(c.search_provider().unwrap().2, 5);
    }

    #[test]
    fn web_search_needs_a_real_openai_kind_provider() {
        assert!(Config::parse(&sample(r#""web_search":{"provider":"nope"},"#)).is_err());
        assert!(Config::parse(&sample(r#""web_search":{"provider":"claude"},"#)).is_err());
    }

    #[test]
    fn rejects_unknown_fallback_tier() {
        assert!(Config::parse(&sample(r#""fallback_tier":"nope","#)).is_err());
    }
}
