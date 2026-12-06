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
    /// How hard an Anthropic model thinks: "low", "medium", "high", "xhigh" or "max". Omit for
    /// the model's own default. Ignored by other providers.
    #[serde(default)]
    pub effort: Option<String>,
}

/// The provider's server-side web search (DeepSeek's `deepseek_web_search` or Anthropic's
/// `web_search`), used only after the user agrees.
#[derive(Deserialize, Clone)]
pub struct WebSearch {
    /// An "openai"-kind provider that is DeepSeek, or an "anthropic"-kind one (then set
    /// `model` to a Claude model such as claude-haiku-5-5).
    pub provider: String,
    /// The docs name `deepseek-flash` for the web tools.
    #[serde(default = "default_search_model")]
    pub model: String,
    /// Searches per user per month; each one adds roughly 10k input tokens.
    #[serde(default = "default_search_limit")]
    pub monthly_limit: u32,
    /// Dollars charged per search on top of the tokens (Anthropic: $10 per 1000 searches).
    /// Omit for 0.01 with an "anthropic"-kind provider and 0 otherwise.
    #[serde(default)]
    pub usd_per_search: Option<f64>,
}

#[derive(Deserialize, Clone)]
pub struct Kv {
    pub account_id: String,
    pub namespace_id: String,
    pub api_token: String,
}

/// One person allowed to use the bot, with optional personal limits (edited on the admin page).
/// Anyone only listed in `allowed_chat_ids` gets the defaults.
#[derive(Deserialize, Clone, Debug)]
pub struct UserCfg {
    pub chat_id: i64,
    /// A label for you; the bot never shows it.
    #[serde(default)]
    pub name: String,
    /// false blocks the person without removing their entry or data.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Replies per month; omit to use the global `monthly_quota`. 0 = no limit.
    #[serde(default)]
    pub monthly_quota: Option<u32>,
    /// Internet searches per month; omit to use `web_search.monthly_limit`. 0 = no limit.
    #[serde(default)]
    pub search_limit: Option<u32>,
    /// Tokens (input + output of the answering model) per month; omit or 0 for no cap.
    #[serde(default)]
    pub monthly_tokens: Option<u64>,
    /// Estimated dollars per month (from `pricing`); omit to use the global
    /// `monthly_budget_usd`. 0 = no limit.
    #[serde(default)]
    pub monthly_budget_usd: Option<f64>,
    /// false: no `/deep`, and the classifier's "research" tier is downgraded to "technical".
    #[serde(default = "yes")]
    pub allow_deep: bool,
    /// true: search the internet without asking first when the classifier wants it (the
    /// search caps still apply). Default false: ask "có/không" each time.
    #[serde(default)]
    pub auto_search: bool,
    /// false: photos this person sends are refused (default true).
    #[serde(default = "yes")]
    pub allow_images: bool,
    /// Reply tone: "doi_thuong" (default), "tinh_cam" or "hai_huoc".
    #[serde(default)]
    pub style: Option<String>,
}

/// The limits that apply to one person once the defaults are filled in.
#[derive(Debug, Clone, PartialEq)]
pub struct Policy {
    pub quota: u32,
    /// Personal search cap; None means the global `web_search.monthly_limit`.
    pub search_limit: Option<u32>,
    pub monthly_tokens: Option<u64>,
    /// None = no dollar cap.
    pub budget_usd: Option<f64>,
    pub allow_deep: bool,
    /// Search without asking first.
    pub auto_search: bool,
    /// May send photos.
    pub allow_images: bool,
    /// One of `STYLES`; "doi_thuong" when unset.
    pub style: String,
}

pub const STYLES: [&str; 3] = ["doi_thuong", "tinh_cam", "hai_huoc"];

/// Style id from what a person typed: the id itself or the Vietnamese name, with or without
/// accents ("tinh_cam", "tình cảm", "hai huoc").
pub fn parse_style(input: &str) -> Option<&'static str> {
    let t = input.trim().to_lowercase().replace([' ', '-'], "_");
    match t.as_str() {
        "doi_thuong" | "đời_thường" | "đời_thuờng" | "1" => Some(STYLES[0]),
        "tinh_cam" | "tình_cảm" | "2" => Some(STYLES[1]),
        "hai_huoc" | "hài_hước" | "3" => Some(STYLES[2]),
        _ => None,
    }
}

/// Price of one model in USD per million tokens, used only to estimate each person's spend.
#[derive(Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Price {
    #[serde(default)]
    pub input: f64,
    #[serde(default)]
    pub output: f64,
}

impl Price {
    pub fn cost(&self, input: u64, output: u64) -> f64 {
        (input as f64 * self.input + output as f64 * self.output) / 1_000_000.0
    }
}

/// One `IP:port` or several (`"listen": "192.168.1.1:8088"` or `["192.168.1.1:8088", "10.0.0.1:8088"]`).
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(untagged)]
pub enum Listen {
    One(String),
    Many(Vec<String>),
}

impl Listen {
    pub fn addrs(&self) -> Vec<&str> {
        match self {
            Listen::One(a) => vec![a.as_str()],
            Listen::Many(v) => v.iter().map(String::as_str).collect(),
        }
    }
}

/// Optional web page for editing this config file from the LAN (see `admin.rs`).
#[derive(Deserialize, Clone)]
pub struct Admin {
    /// Address to listen on, e.g. "192.168.1.1:8088", or a list of them to answer on several
    /// router addresses. Use LAN IPs, never WAN.
    pub listen: Listen,
    /// HTTP Basic password (any user name). Must not be empty.
    pub password: String,
}

#[derive(Deserialize)]
pub struct Config {
    /// Optional config-editing page; omit to not start it.
    #[serde(default)]
    pub admin: Option<Admin>,
    /// Optional Cloudflare KV backup; omit to run local-only.
    #[serde(default)]
    pub kv: Option<Kv>,
    /// Optional internet search; omit to never search.
    #[serde(default)]
    pub web_search: Option<WebSearch>,
    pub telegram_token: String,
    /// People with default limits (the older, simpler way to whitelist). `users` wins if both
    /// name the same chat id.
    #[serde(default)]
    pub allowed_chat_ids: Vec<i64>,
    /// People with personal names and limits.
    #[serde(default)]
    pub users: Vec<UserCfg>,
    #[serde(default = "default_data_dir")]
    pub data_dir: String,
    #[serde(default = "default_quota")]
    pub monthly_quota: u32,
    /// Default estimated dollars per person per month; 0 = no limit.
    #[serde(default)]
    pub monthly_budget_usd: f64,
    /// USD per million tokens, by model name. Models not listed count as free (Cloudflare).
    #[serde(default)]
    pub pricing: HashMap<String, Price>,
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
            if let Some(e) = t.effort.as_deref() {
                if !["low", "medium", "high", "xhigh", "max"].contains(&e) {
                    return Err(format!(
                        "tier '{name}': effort '{e}' không hợp lệ (low, medium, high, xhigh, max)"
                    ));
                }
            }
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
                Some(p) if !["openai", "anthropic"].contains(&p.kind.as_str()) => {
                    return Err(
                        "web_search cần provider kiểu 'openai' (DeepSeek) hoặc 'anthropic'"
                            .to_string(),
                    )
                }
                Some(_) => {}
            }
        }
        if let Some(fee) = cfg.web_search.as_ref().and_then(|w| w.usd_per_search) {
            if !fee.is_finite() || fee < 0.0 {
                return Err("web_search.usd_per_search phải là số từ 0 trở lên".to_string());
            }
        }
        if !cfg.tiers.contains_key(&cfg.fallback_tier) {
            return Err(format!(
                "fallback_tier '{}' không có trong tiers",
                cfg.fallback_tier
            ));
        }
        let mut seen = std::collections::HashSet::new();
        for u in &cfg.users {
            if !seen.insert(u.chat_id) {
                return Err(format!("users: chat_id {} bị trùng", u.chat_id));
            }
            if let Some(s) = u.style.as_deref().filter(|s| !STYLES.contains(s)) {
                return Err(format!(
                    "users: style '{s}' không hợp lệ (doi_thuong, tinh_cam, hai_huoc)"
                ));
            }
        }
        let bad_price = cfg
            .pricing
            .values()
            .any(|p| !(p.input >= 0.0 && p.output >= 0.0));
        let bad_budget = cfg.monthly_budget_usd < 0.0
            || cfg
                .users
                .iter()
                .any(|u| u.monthly_budget_usd.is_some_and(|b| b < 0.0));
        if bad_price || bad_budget {
            return Err("pricing và monthly_budget_usd không được âm".to_string());
        }
        if cfg.allowed_ids().is_empty() {
            return Err("không có người dùng nào được phép (users / allowed_chat_ids)".to_string());
        }
        if let Some(a) = &cfg.admin {
            if a.password.len() < 8 {
                return Err("admin.password phải có ít nhất 8 ký tự".to_string());
            }
            let addrs = a.listen.addrs();
            if addrs.is_empty() {
                return Err("admin.listen không được để trống".to_string());
            }
            for l in addrs {
                if l.parse::<std::net::SocketAddr>().is_err() {
                    return Err(format!(
                        "admin.listen '{l}' không phải địa chỉ dạng IP:cổng"
                    ));
                }
            }
        }
        Ok(cfg)
    }

    /// Everyone who may use the bot: enabled `users` plus ids only in `allowed_chat_ids`.
    pub fn allowed_ids(&self) -> Vec<i64> {
        let mut v: Vec<i64> = self
            .users
            .iter()
            .filter(|u| u.enabled)
            .map(|u| u.chat_id)
            .collect();
        for id in &self.allowed_chat_ids {
            if !v.contains(id) && !self.users.iter().any(|u| u.chat_id == *id) {
                v.push(*id);
            }
        }
        v
    }

    /// Limits for this person, or None if they are not allowed to use the bot.
    pub fn policy(&self, chat_id: i64) -> Option<Policy> {
        match self.users.iter().find(|u| u.chat_id == chat_id) {
            Some(u) if !u.enabled => None,
            Some(u) => Some(Policy {
                quota: u.monthly_quota.unwrap_or(self.monthly_quota),
                search_limit: u.search_limit,
                // 0 = no cap, same as for quota and searches
                monthly_tokens: u.monthly_tokens.filter(|&t| t != 0),
                budget_usd: self.budget_of(u.monthly_budget_usd),
                allow_deep: u.allow_deep,
                auto_search: u.auto_search,
                allow_images: u.allow_images,
                style: u.style.clone().unwrap_or_else(|| STYLES[0].to_string()),
            }),
            None => self.allowed_chat_ids.contains(&chat_id).then_some(Policy {
                quota: self.monthly_quota,
                search_limit: None,
                monthly_tokens: None,
                budget_usd: self.budget_of(None),
                allow_deep: true,
                auto_search: false,
                allow_images: true,
                style: STYLES[0].to_string(),
            }),
        }
    }

    /// Personal dollar cap, else the global one; 0 or negative means no cap.
    fn budget_of(&self, personal: Option<f64>) -> Option<f64> {
        Some(personal.unwrap_or(self.monthly_budget_usd)).filter(|&b| b > 0.0)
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

    /// Dollars one search costs on top of its tokens: `web_search.usd_per_search`, else 0.01 for
    /// Anthropic's search tool and 0 for any other provider (its fee is not known here).
    pub fn search_fee_usd(&self) -> f64 {
        let Some(ws) = &self.web_search else {
            return 0.0;
        };
        ws.usd_per_search.unwrap_or_else(|| {
            match self.providers.get(&ws.provider).map(|p| p.kind.as_str()) {
                Some("anthropic") => 0.01,
                _ => 0.0,
            }
        })
    }

    /// Backup classifiers, tried in order when the main classify call fails (e.g. the free
    /// Cloudflare quota ran out): tiers `classify_backup`, `classify_backup2`, `classify_backup3`.
    /// Tiers that are absent or whose provider is disabled are skipped.
    pub fn classify_backups(&self) -> Vec<(&Provider, &str, Option<&str>, u32)> {
        ["classify_backup", "classify_backup2", "classify_backup3"]
            .iter()
            .filter_map(|name| self.tier_call(name))
            .collect()
    }

    /// The optional `memory` tier: a stronger model for the rare memory jobs (compaction, fact
    /// cleanup). Absent, or with its provider disabled: those jobs use the classify chain.
    pub fn memory_tier(&self) -> Option<(&Provider, &str, Option<&str>, u32)> {
        self.tier_call("memory")
    }

    /// Provider, model, effort and token budget of an optional tier; `None` if the tier is absent
    /// or its provider is disabled.
    fn tier_call(&self, name: &str) -> Option<(&Provider, &str, Option<&str>, u32)> {
        let t = self.tiers.get(name)?;
        let p = self.providers.get(&t.provider).filter(|p| p.enabled)?;
        Some((
            p,
            t.model.as_str(),
            t.effort.as_deref(),
            self.max_tokens(name),
        ))
    }

    /// The tier's thinking effort, if set.
    pub fn effort(&self, tier: &str) -> Option<&str> {
        self.tiers[tier].effort.as_deref()
    }

    /// Output token budget for a tier: the configured value, else a default sized for the tier
    /// (reasoning models need much more than the visible answer alone).
    pub fn max_tokens(&self, tier: &str) -> u32 {
        self.tiers[tier].max_tokens.unwrap_or(match tier {
            "classify" | "casual" => 1024,
            "classify_backup" | "classify_backup2" | "classify_backup3" => 2048,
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
    fn memory_tier_is_optional_and_needs_an_enabled_provider() {
        assert!(Config::parse(&sample("")).unwrap().memory_tier().is_none());
        let with = |provider: &str| {
            let raw = sample("").replace(
                r#""tiers":{"#,
                &format!(
                    r#""tiers":{{"memory":{{"provider":"{provider}","model":"mm","effort":"low","max_tokens":999}},"#
                ),
            );
            Config::parse(&raw).unwrap()
        };
        let c = with("ds");
        let (p, model, effort, max) = c.memory_tier().unwrap();
        assert_eq!(
            (p.base_url.as_str(), model, effort, max),
            ("https://ds.example", "mm", Some("low"), 999)
        );
        // the "claude" provider is disabled in the sample: the tier is skipped, not an error
        assert!(with("claude").memory_tier().is_none());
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
    fn search_fee_defaults_by_provider_kind_and_can_be_set() {
        let c = Config::parse(&sample("")).unwrap();
        assert_eq!(c.search_fee_usd(), 0.0);
        let c = Config::parse(&sample(r#""web_search":{"provider":"ds"},"#)).unwrap();
        assert_eq!(
            c.search_fee_usd(),
            0.0,
            "an openai-kind provider has no known fee"
        );
        let c = Config::parse(&sample(
            r#""web_search":{"provider":"claude","model":"m"},"#,
        ))
        .unwrap();
        assert_eq!(c.search_fee_usd(), 0.01);
        let c = Config::parse(&sample(
            r#""web_search":{"provider":"claude","model":"m","usd_per_search":0.02},"#,
        ))
        .unwrap();
        assert_eq!(c.search_fee_usd(), 0.02);
        assert!(Config::parse(&sample(
            r#""web_search":{"provider":"claude","model":"m","usd_per_search":-1},"#
        ))
        .is_err());
    }

    #[test]
    fn web_search_needs_a_real_openai_kind_provider() {
        assert!(Config::parse(&sample(r#""web_search":{"provider":"nope"},"#)).is_err());
        // a Claude provider is fine too (Anthropic's own search tool)
        assert!(Config::parse(&sample(
            r#""web_search":{"provider":"claude","model":"m"},"#
        ))
        .is_ok());
    }

    #[test]
    fn users_override_defaults_and_can_be_disabled() {
        let extra = r#""monthly_quota":100,"users":[
            {"chat_id":2,"name":"An","monthly_quota":10,"search_limit":0,"monthly_tokens":5000,"allow_deep":false,"auto_search":true,"allow_images":false},
            {"chat_id":3,"enabled":false},{"chat_id":4}],"#;
        let raw =
            sample(extra).replace(r#""allowed_chat_ids":[1]"#, r#""allowed_chat_ids":[1,2,3]"#);
        let c = Config::parse(&raw).unwrap();
        let mut ids = c.allowed_ids();
        ids.sort();
        assert_eq!(ids, vec![1, 2, 4]); // 3 is disabled even though it is also in allowed_chat_ids
        let p1 = c.policy(1).unwrap();
        assert_eq!(
            (p1.quota, p1.search_limit, p1.monthly_tokens, p1.allow_deep),
            (100, None, None, true)
        );
        let p2 = c.policy(2).unwrap();
        assert_eq!(
            (p2.quota, p2.search_limit, p2.monthly_tokens, p2.allow_deep),
            (10, Some(0), Some(5000), false)
        );
        assert!(c.policy(3).is_none());
        assert!(!p1.auto_search && p2.auto_search);
        assert!(!c.policy(4).unwrap().auto_search);
        assert!(p1.allow_images && c.policy(4).unwrap().allow_images && !p2.allow_images);
        let zero = raw.replace(
            r#"{"chat_id":4}"#,
            r#"{"chat_id":4,"monthly_quota":0,"monthly_tokens":0}"#,
        );
        let p4 = Config::parse(&zero).unwrap().policy(4).unwrap();
        assert_eq!((p4.quota, p4.monthly_tokens), (0, None)); // 0 = unlimited, kept as 0 for quota
        assert_eq!(c.policy(4).unwrap().quota, 100);
        assert!(c.policy(99).is_none());
    }

    #[test]
    fn user_style_defaults_and_is_validated() {
        let ok = sample(r#""users":[{"chat_id":7,"style":"hai_huoc"},{"chat_id":8}],"#);
        let c = Config::parse(&ok).unwrap();
        assert_eq!(c.policy(7).unwrap().style, "hai_huoc");
        assert_eq!(c.policy(8).unwrap().style, "doi_thuong");
        assert_eq!(c.policy(1).unwrap().style, "doi_thuong");
        let bad = sample(r#""users":[{"chat_id":7,"style":"la_het"}],"#);
        assert!(Config::parse(&bad).is_err());
    }

    #[test]
    fn parse_style_accepts_ids_and_vietnamese_names() {
        assert_eq!(parse_style("tinh_cam"), Some("tinh_cam"));
        assert_eq!(parse_style(" Tình Cảm "), Some("tinh_cam"));
        assert_eq!(parse_style("hài hước"), Some("hai_huoc"));
        assert_eq!(parse_style("hai huoc"), Some("hai_huoc"));
        assert_eq!(parse_style("đời thường"), Some("doi_thuong"));
        assert_eq!(parse_style("2"), Some("tinh_cam"));
        assert_eq!(parse_style("la het"), None);
        assert_eq!(parse_style(""), None);
    }

    #[test]
    fn users_must_be_unique_and_someone_must_be_allowed() {
        let dup = r#""users":[{"chat_id":5},{"chat_id":5}],"#;
        assert!(Config::parse(&sample(dup)).is_err());
        let none = sample("").replace(r#""allowed_chat_ids":[1]"#, r#""allowed_chat_ids":[]"#);
        assert!(Config::parse(&none).is_err());
        let off = sample(r#""users":[{"chat_id":1,"enabled":false}],"#);
        assert!(Config::parse(&off).is_err());
    }

    #[test]
    fn admin_section_is_validated() {
        let ok = r#""admin":{"listen":"127.0.0.1:8088","password":"longenough"},"#;
        assert!(Config::parse(&sample(ok)).unwrap().admin.is_some());
        let short = r#""admin":{"listen":"127.0.0.1:8088","password":"abc"},"#;
        assert!(Config::parse(&sample(short)).is_err());
        let bad = r#""admin":{"listen":"router:80","password":"longenough"},"#;
        assert!(Config::parse(&sample(bad)).is_err());
        // several addresses, each checked
        let two = r#""admin":{"listen":["192.168.2.1:8088","192.168.191.2:8088"],"password":"longenough"},"#;
        let c = Config::parse(&sample(two)).unwrap();
        assert_eq!(
            c.admin.unwrap().listen.addrs(),
            ["192.168.2.1:8088", "192.168.191.2:8088"]
        );
        let one_bad = r#""admin":{"listen":["192.168.2.1:8088","nope"],"password":"longenough"},"#;
        assert!(Config::parse(&sample(one_bad)).is_err());
        let none = r#""admin":{"listen":[],"password":"longenough"},"#;
        assert!(Config::parse(&sample(none)).is_err());
    }

    #[test]
    fn rejects_unknown_fallback_tier() {
        assert!(Config::parse(&sample(r#""fallback_tier":"nope","#)).is_err());
    }

    #[test]
    fn dollar_budget_follows_the_same_zero_rules() {
        let c = Config::parse(&sample(
            r#""monthly_budget_usd":2.5,"pricing":{"m":{"input":3,"output":15}},"users":[
            {"chat_id":1,"monthly_budget_usd":9},{"chat_id":2,"monthly_budget_usd":0},{"chat_id":3}],"#,
        ))
        .unwrap();
        assert_eq!(c.policy(1).unwrap().budget_usd, Some(9.0));
        assert_eq!(c.policy(2).unwrap().budget_usd, None); // 0 = unlimited
        assert_eq!(c.policy(3).unwrap().budget_usd, Some(2.5)); // global default
        assert!((c.pricing["m"].cost(1_000_000, 100_000) - 4.5).abs() < 1e-9);
        assert!(Config::parse(&sample(r#""monthly_budget_usd":-1,"#)).is_err());
    }

    #[test]
    fn tier_effort_is_optional_and_validated() {
        let c = Config::parse(&sample("")).unwrap();
        assert_eq!(c.effort("research"), None);
        let with = sample("").replace(
            r#""research":{"provider":"ds","model":"m"}"#,
            r#""research":{"provider":"ds","model":"m","effort":"medium"}"#,
        );
        assert_eq!(
            Config::parse(&with).unwrap().effort("research"),
            Some("medium")
        );
        let bad = with.replace("medium", "ultra");
        assert!(Config::parse(&bad).is_err());
    }
}
