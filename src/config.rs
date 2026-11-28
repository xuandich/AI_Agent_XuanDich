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
    pub telegram_token: String,
    pub allowed_chat_ids: Vec<i64>,
    #[serde(default = "default_data_dir")]
    pub data_dir: String,
    #[serde(default = "default_quota")]
    pub monthly_quota: u32,
    /// Minimum seconds between KV uploads for one user (free tier allows ~1000 writes/day).
    #[serde(default = "default_backup_secs")]
    pub backup_interval_secs: u64,
    pub providers: HashMap<String, Provider>,
    pub tiers: HashMap<String, Tier>,
}

impl Config {
    pub fn load(path: &str) -> Result<Config, String> {
        let raw = std::fs::read_to_string(path).map_err(|e| format!("đọc {path}: {e}"))?;
        let cfg: Config = serde_json::from_str(&raw).map_err(|e| format!("parse {path}: {e}"))?;
        for (name, t) in &cfg.tiers {
            if !cfg.providers.contains_key(&t.provider) {
                return Err(format!("tier '{name}' dùng provider không tồn tại: {}", t.provider));
            }
        }
        for need in ["classify", "casual", "social", "technical", "research"] {
            if !cfg.tiers.contains_key(need) {
                return Err(format!("thiếu tier '{need}' trong config"));
            }
        }
        Ok(cfg)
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
