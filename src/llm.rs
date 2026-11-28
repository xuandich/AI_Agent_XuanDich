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
        Msg {
            role: role.into(),
            content: content.into(),
        }
    }
}

pub fn chat(p: &Provider, model: &str, msgs: &[Msg], max_tokens: u32) -> Result<String, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(90))
        .build();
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
            format!(
                "HTTP {code}: {}",
                body.chars().take(300).collect::<String>()
            )
        }
        other => other.to_string(),
    }
}

fn openai(
    a: &ureq::Agent,
    p: &Provider,
    model: &str,
    msgs: &[Msg],
    max_tokens: u32,
) -> Result<String, String> {
    let url = format!("{}/chat/completions", p.base_url.trim_end_matches('/'));
    let m: Vec<Value> = msgs
        .iter()
        .map(|m| json!({"role": m.role, "content": m.content}))
        .collect();
    let body = json!({"model": model, "messages": m, "max_tokens": max_tokens});
    let v: Value = a
        .post(&url)
        .set("Authorization", &format!("Bearer {}", p.api_key))
        .send_json(body)
        .map_err(http_err)?
        .into_json()
        .map_err(|e| e.to_string())?;
    parse_openai_reply(&v)
}

/// Ready for when Claude is switched on (provider "enabled": true). Not used by default.
fn anthropic(
    a: &ureq::Agent,
    p: &Provider,
    model: &str,
    msgs: &[Msg],
    max_tokens: u32,
) -> Result<String, String> {
    let url = format!("{}/v1/messages", p.base_url.trim_end_matches('/'));
    let system: Vec<&str> = msgs
        .iter()
        .filter(|m| m.role == "system")
        .map(|m| m.content.as_str())
        .collect();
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
    parse_anthropic_reply(&v)
}

const TRUNCATED_NOTE: &str = "\n\n[…câu trả lời bị cắt vì chạm giới hạn độ dài]";
const OUT_OF_TOKENS: &str = "model hết giới hạn token trước khi ra câu trả lời";

fn snippet(v: &Value) -> String {
    v.to_string().chars().take(200).collect()
}

/// Reasoning models (deepseek-reasoner, gpt-oss) spend max_tokens on thinking first, so a hard
/// question can end with finish_reason "length" and no answer. Report that clearly instead of
/// returning an empty reply, and flag answers that were cut short.
fn parse_openai_reply(v: &Value) -> Result<String, String> {
    let choice = &v["choices"][0];
    let content = choice["message"]["content"]
        .as_str()
        .map(str::trim)
        .unwrap_or("");
    let cut = choice["finish_reason"].as_str() == Some("length");
    if content.is_empty() {
        return Err(if cut {
            format!("{OUT_OF_TOKENS} (finish_reason=length)")
        } else {
            format!("phản hồi rỗng/không hợp lệ: {}", snippet(v))
        });
    }
    Ok(if cut {
        format!("{content}{TRUNCATED_NOTE}")
    } else {
        content.to_string()
    })
}

fn parse_anthropic_reply(v: &Value) -> Result<String, String> {
    let content = v["content"][0]["text"]
        .as_str()
        .map(str::trim)
        .unwrap_or("");
    let cut = v["stop_reason"].as_str() == Some("max_tokens");
    if content.is_empty() {
        return Err(if cut {
            format!("{OUT_OF_TOKENS} (stop_reason=max_tokens)")
        } else {
            format!("phản hồi Anthropic không hợp lệ: {}", snippet(v))
        });
    }
    Ok(if cut {
        format!("{content}{TRUNCATED_NOTE}")
    } else {
        content.to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oa(content: Value, finish: &str) -> Value {
        json!({"choices":[{"message":{"content":content},"finish_reason":finish}]})
    }

    #[test]
    fn normal_reply_is_trimmed() {
        assert_eq!(
            parse_openai_reply(&oa(json!("  xin chào \n"), "stop")).unwrap(),
            "xin chào"
        );
    }

    #[test]
    fn empty_reply_after_hitting_the_token_limit_is_a_clear_error() {
        let e = parse_openai_reply(&oa(json!(""), "length")).unwrap_err();
        assert!(e.contains("hết giới hạn token"));
        let e = parse_openai_reply(&oa(Value::Null, "length")).unwrap_err();
        assert!(e.contains("finish_reason=length"));
    }

    #[test]
    fn empty_reply_for_other_reasons_is_an_invalid_response() {
        assert!(parse_openai_reply(&oa(json!(""), "stop"))
            .unwrap_err()
            .contains("rỗng"));
        assert!(parse_openai_reply(&json!({})).is_err());
    }

    #[test]
    fn truncated_but_non_empty_reply_is_flagged() {
        let r = parse_openai_reply(&oa(json!("một nửa câu"), "length")).unwrap();
        assert!(r.starts_with("một nửa câu") && r.contains("bị cắt"));
    }

    #[test]
    fn anthropic_replies_follow_the_same_rules() {
        let ok = json!({"content":[{"text":" hi "}],"stop_reason":"end_turn"});
        assert_eq!(parse_anthropic_reply(&ok).unwrap(), "hi");
        let cut = json!({"content":[{"text":"abc"}],"stop_reason":"max_tokens"});
        assert!(parse_anthropic_reply(&cut).unwrap().contains("bị cắt"));
        assert!(parse_anthropic_reply(&json!({"content":[]})).is_err());
    }
}
