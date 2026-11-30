//! DeepSeek account balance (`GET /user/balance`), shown on the admin page. The provider only
//! reports the whole account, not who spent it, so per-person spend stays estimated in the bot.

use crate::config::{Config, Provider};
use serde_json::Value;
use std::time::Duration;

/// The first enabled provider whose address is DeepSeek's.
pub fn deepseek_provider(cfg: &Config) -> Option<&Provider> {
    let mut names: Vec<_> = cfg.providers.iter().collect();
    names.sort_by(|a, b| a.0.cmp(b.0));
    names
        .into_iter()
        .map(|(_, p)| p)
        .find(|p| p.enabled && p.kind == "openai" && p.base_url.contains("deepseek"))
}

/// One line such as "DeepSeek còn: 0.05 USD · 6.72 CNY".
pub fn deepseek_line(p: &Provider) -> Result<String, String> {
    let url = format!("{}/user/balance", p.base_url.trim_end_matches('/'));
    let v: Value = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(15))
        .build()
        .get(&url)
        .set("Authorization", &format!("Bearer {}", p.api_key))
        .call()
        .map_err(|e| e.to_string().replace(&p.api_key, "<KEY>"))?
        .into_json()
        .map_err(|e| e.to_string())?;
    parse_line(&v)
}

fn parse_line(v: &Value) -> Result<String, String> {
    let infos = v["balance_infos"]
        .as_array()
        .ok_or("phản hồi không có balance_infos")?;
    let parts: Vec<String> = infos
        .iter()
        .filter_map(|b| {
            Some(format!(
                "{} {}",
                b["total_balance"].as_str()?,
                b["currency"].as_str()?
            ))
        })
        .collect();
    if parts.is_empty() {
        return Err("phản hồi không có số dư".to_string());
    }
    let note = if v["is_available"].as_bool() == Some(false) {
        " (tài khoản không đủ số dư để gọi API)"
    } else {
        ""
    };
    Ok(format!("DeepSeek còn: {}{note}", parts.join(" · ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn formats_every_currency() {
        let v = json!({"is_available":true,"balance_infos":[
            {"currency":"USD","total_balance":"0.05"},{"currency":"CNY","total_balance":"6.72"}]});
        assert_eq!(parse_line(&v).unwrap(), "DeepSeek còn: 0.05 USD · 6.72 CNY");
    }

    #[test]
    fn flags_an_empty_account_and_bad_replies() {
        let v = json!({"is_available":false,"balance_infos":[
            {"currency":"USD","total_balance":"0.00"}]});
        assert!(parse_line(&v).unwrap().contains("không đủ số dư"));
        assert!(parse_line(&json!({"error":"x"})).is_err());
        assert!(parse_line(&json!({"balance_infos":[]})).is_err());
    }

    #[test]
    #[ignore = "calls the real DeepSeek API with the key in config.json"]
    fn live_balance() {
        let cfg = Config::load("config.json").expect("config.json");
        let p = deepseek_provider(&cfg).expect("provider deepseek");
        println!("{}", deepseek_line(p).expect("balance"));
    }
}
