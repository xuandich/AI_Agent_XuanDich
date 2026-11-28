use crate::config::Provider;
use serde_json::{json, Value};
use std::time::Duration;

#[derive(Clone)]
pub struct Msg {
    pub role: String,
    pub content: String,
}

impl Msg {
    pub fn new(role: &str, content: &str) -> Msg {
        Msg { role: role.into(), content: content.into() }
    }
}

pub fn chat(p: &Provider, model: &str, msgs: &[Msg], max_tokens: u32) -> Result<String, String> {
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(90)).build();
    match p.kind.as_str() {
        "openai" => openai(&agent, p, model, msgs, max_tokens),
        "anthropic" => anthropic(&agent, p, model, msgs, max_tokens),
        k => Err(format!("provider kind không hỗ trợ: {k}")),
    }
}

fn http_err(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, resp) => {
            let body = resp.into_string().unwrap_or_default();
            format!("HTTP {code}: {}", body.chars().take(300).collect::<String>())
        }
        other => other.to_string(),
    }
}

fn openai(a: &ureq::Agent, p: &Provider, model: &str, msgs: &[Msg], max_tokens: u32) -> Result<String, String> {
    let url = format!("{}/chat/completions", p.base_url.trim_end_matches('/'));
    let m: Vec<Value> = msgs.iter().map(|m| json!({"role": m.role, "content": m.content})).collect();
    let body = json!({"model": model, "messages": m, "max_tokens": max_tokens});
    let v: Value = a
        .post(&url)
        .set("Authorization", &format!("Bearer {}", p.api_key))
        .send_json(body)
        .map_err(http_err)?
        .into_json()
        .map_err(|e| e.to_string())?;
    v["choices"][0]["message"]["content"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.trim().to_string())
        .ok_or_else(|| format!("phản hồi rỗng/không hợp lệ: {}", v.to_string().chars().take(200).collect::<String>()))
}

/// Ready for when Claude is switched on (provider "enabled": true). Not used by default.
fn anthropic(a: &ureq::Agent, p: &Provider, model: &str, msgs: &[Msg], max_tokens: u32) -> Result<String, String> {
    let url = format!("{}/v1/messages", p.base_url.trim_end_matches('/'));
    let system: Vec<&str> = msgs.iter().filter(|m| m.role == "system").map(|m| m.content.as_str()).collect();
    let m: Vec<Value> = msgs
        .iter()
        .filter(|m| m.role != "system")
        .map(|m| json!({"role": m.role, "content": m.content}))
        .collect();
    let body = json!({"model": model, "max_tokens": max_tokens, "system": system.join("\n"), "messages": m});
    let v: Value = a
        .post(&url)
        .set("x-api-key", &p.api_key)
        .set("anthropic-version", "2023-06-01")
        .send_json(body)
        .map_err(http_err)?
        .into_json()
        .map_err(|e| e.to_string())?;
    v["content"][0]["text"]
        .as_str()
        .map(|s| s.trim().to_string())
        .ok_or_else(|| "phản hồi Anthropic không hợp lệ".to_string())
}
