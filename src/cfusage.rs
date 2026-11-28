//! Workers AI neurons used today, from Cloudflare's GraphQL analytics (needs "Account Analytics:
//! Read" on the token). The free plan allows 10,000 neurons per day, reset at 00:00 UTC.

use crate::config::Kv;
use crate::store;
use serde_json::{json, Value};
use std::time::Duration;

pub const FREE_DAILY_NEURONS: f64 = 10_000.0;

pub fn neurons_today(kv: &Kv) -> Result<f64, String> {
    let (y, m, d) = store::date_for(store::now_secs(), 0);
    let day = format!("{y:04}-{m:02}-{d:02}");
    let query = format!(
        "{{viewer{{accounts(filter:{{accountTag:\"{}\"}}){{aiInferenceAdaptiveGroups(limit:100,\
         filter:{{datetime_geq:\"{day}T00:00:00Z\"}}){{sum{{totalNeurons}}}}}}}}}}",
        kv.account_id
    );
    let v: Value = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(20))
        .build()
        .post("https://api.cloudflare.com/client/v4/graphql")
        .set("Authorization", &format!("Bearer {}", kv.api_token))
        .send_json(json!({ "query": query }))
        .map_err(|e| e.to_string().replace(&kv.api_token, "<TOKEN>"))?
        .into_json()
        .map_err(|e| e.to_string())?;
    parse_neurons(&v)
}

fn parse_neurons(v: &Value) -> Result<f64, String> {
    if let Some(msg) = v["errors"][0]["message"].as_str() {
        return Err(msg.to_string());
    }
    let groups = v["data"]["viewer"]["accounts"][0]["aiInferenceAdaptiveGroups"]
        .as_array()
        .ok_or("phản hồi không có dữ liệu")?;
    Ok(groups
        .iter()
        .filter_map(|g| g["sum"]["totalNeurons"].as_f64())
        .sum())
}

pub fn usage_line(used: f64) -> String {
    let left = (FREE_DAILY_NEURONS - used).max(0.0);
    format!(
        "Cloudflare hôm nay: {:.0}/{:.0} neuron (còn {:.0}%, reset 0h UTC)",
        used,
        FREE_DAILY_NEURONS,
        left / FREE_DAILY_NEURONS * 100.0
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_neurons_over_models() {
        let v = json!({"data":{"viewer":{"accounts":[{"aiInferenceAdaptiveGroups":[
            {"sum":{"totalNeurons":1000.5}},{"sum":{"totalNeurons":500.0}}]}]}},"errors":null});
        assert_eq!(parse_neurons(&v), Ok(1500.5));
    }

    #[test]
    fn no_usage_yet_is_zero_and_errors_are_reported() {
        let v = json!({"data":{"viewer":{"accounts":[{"aiInferenceAdaptiveGroups":[]}]}}});
        assert_eq!(parse_neurons(&v), Ok(0.0));
        let e = json!({"data":null,"errors":[{"message":"not authorized for that account"}]});
        assert_eq!(
            parse_neurons(&e),
            Err("not authorized for that account".into())
        );
    }

    #[test]
    fn line_shows_percent_left_and_never_goes_negative() {
        assert!(usage_line(2500.0).contains("2500/10000 neuron (còn 75%"));
        assert!(usage_line(12000.0).contains("còn 0%"));
    }

    /// Live check against the real account: `cargo test live_neurons -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_neurons() {
        let cfg = crate::config::Config::load("config.json").expect("config.json");
        let line = neurons_today(cfg.kv.as_ref().expect("kv")).map(usage_line);
        println!("{line:?}");
        assert!(line.is_ok());
    }
}
