use crate::config::Provider;
use serde_json::{json, Value};
use std::time::Duration;

/// A photo kept in memory only, already base64-encoded for the API. Never written to disk.
#[derive(Clone)]
pub struct Image {
    media_type: String,
    b64: String,
}

impl Image {
    pub fn new(media_type: &str, bytes: &[u8]) -> Image {
        Image {
            media_type: media_type.into(),
            b64: base64(bytes),
        }
    }
}

/// Standard base64 with padding (no crate needed for this).
fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

#[derive(Clone)]
pub struct Msg {
    pub role: String,
    pub content: String,
    pub image: Option<Image>,
}

impl Msg {
    pub fn new(role: &str, content: &str) -> Msg {
        Msg {
            role: role.into(),
            content: content.into(),
            image: None,
        }
    }

    pub fn with_image(role: &str, content: &str, image: Option<Image>) -> Msg {
        Msg {
            image,
            ..Msg::new(role, content)
        }
    }
}

/// Said in place of the photo to models that cannot see images.
const NO_VISION_NOTE: &str = "[Người dùng gửi kèm một ảnh nhưng model này không xem được ảnh] ";

/// Anthropic content: a plain string, or image + text blocks when the message has a photo.
fn anthropic_content(m: &Msg) -> Value {
    match &m.image {
        None => json!(m.content),
        Some(i) => json!([
            {"type": "image", "source": {"type": "base64", "media_type": i.media_type, "data": i.b64}},
            {"type": "text", "text": m.content},
        ]),
    }
}

/// Tokens the provider billed for one call (0 if it did not report them).
#[derive(Debug, Default, PartialEq, Clone, Copy)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
}

pub fn chat(p: &Provider, model: &str, msgs: &[Msg], max_tokens: u32) -> Result<String, String> {
    chat_usage(p, model, msgs, max_tokens, None).map(|(t, _)| t)
}

/// `effort` ("low" | "medium" | "high" | …) is sent only to Anthropic models, which use it to
/// decide how long to think; other providers ignore it.
pub fn chat_usage(
    p: &Provider,
    model: &str,
    msgs: &[Msg],
    max_tokens: u32,
    effort: Option<&str>,
) -> Result<(String, Usage), String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(90))
        .build();
    match p.kind.as_str() {
        "openai" => openai(&agent, p, model, msgs, max_tokens),
        "anthropic" => match anthropic(&agent, p, model, msgs, max_tokens, effort) {
            // Thinking can eat the whole budget before any text comes out: try once more with
            // twice the room instead of telling the user the model is unavailable.
            Err(e) if is_out_of_tokens(&e) => match retry_budget(max_tokens) {
                Some(more) => {
                    eprintln!("{model}: hết {max_tokens} token mà chưa ra chữ, thử lại với {more}");
                    anthropic(&agent, p, model, msgs, more, effort)
                }
                None => Err(e),
            },
            other => other,
        },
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
) -> Result<(String, Usage), String> {
    let url = format!("{}/chat/completions", p.base_url.trim_end_matches('/'));
    let m: Vec<Value> = msgs
        .iter()
        .map(|m| {
            let note = if m.image.is_some() {
                NO_VISION_NOTE
            } else {
                ""
            };
            json!({"role": m.role, "content": format!("{note}{}", m.content)})
        })
        .collect();
    let body = json!({"model": model, "messages": m, "max_tokens": max_tokens});
    let v: Value = a
        .post(&url)
        .set("Authorization", &format!("Bearer {}", p.api_key))
        .send_json(body)
        .map_err(http_err)?
        .into_json()
        .map_err(|e| e.to_string())?;
    Ok((parse_openai_reply(&v)?, openai_usage(&v)))
}

fn openai_usage(v: &Value) -> Usage {
    Usage {
        input: v["usage"]["prompt_tokens"].as_u64().unwrap_or(0),
        output: v["usage"]["completion_tokens"].as_u64().unwrap_or(0),
    }
}

/// Ready for when Claude is switched on (provider "enabled": true). Not used by default.
fn anthropic(
    a: &ureq::Agent,
    p: &Provider,
    model: &str,
    msgs: &[Msg],
    max_tokens: u32,
    effort: Option<&str>,
) -> Result<(String, Usage), String> {
    let url = format!("{}/v1/messages", p.base_url.trim_end_matches('/'));
    let mut body = anthropic_body(model, msgs, max_tokens);
    if let Some(e) = effort {
        // Thinking itself is left to the model (adaptive); effort only sets how much it spends.
        body["output_config"] = json!({ "effort": e });
    }
    let v: Value = a
        .post(&url)
        .set("x-api-key", &p.api_key)
        .set("anthropic-version", "2023-06-01")
        .send_json(body)
        .map_err(http_err)?
        .into_json()
        .map_err(|e| e.to_string())?;
    let usage = Usage {
        input: v["usage"]["input_tokens"].as_u64().unwrap_or(0),
        output: v["usage"]["output_tokens"].as_u64().unwrap_or(0),
    };
    Ok((parse_anthropic_reply(&v)?, usage))
}

/// The request body shared by plain and web-search calls: system messages are joined into the
/// top-level `system` field, the rest stay in `messages`.
fn anthropic_body(model: &str, msgs: &[Msg], max_tokens: u32) -> Value {
    let system: Vec<&str> = msgs
        .iter()
        .filter(|m| m.role == "system")
        .map(|m| m.content.as_str())
        .collect();
    let m: Vec<Value> = msgs
        .iter()
        .filter(|m| m.role != "system")
        .map(|m| json!({"role": m.role, "content": anthropic_content(m)}))
        .collect();
    json!({"model": model, "max_tokens": max_tokens, "system": system.join("\n"), "messages": m})
}

/// Most output tokens a retry may ask for.
const RETRY_MAX_TOKENS: u32 = 16_000;

/// The reply was empty because the model spent its whole budget (on thinking).
fn is_out_of_tokens(err: &str) -> bool {
    err.starts_with(OUT_OF_TOKENS)
}

/// Budget for the single retry: double, capped; None if there is nothing left to add.
fn retry_budget(max_tokens: u32) -> Option<u32> {
    let more = max_tokens.saturating_mul(2).min(RETRY_MAX_TOKENS);
    (more > max_tokens).then_some(more)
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
    // Newer models may put a "thinking" block (or tool blocks) before the answer: keep only the
    // text blocks, in order.
    let joined: String = v["content"]
        .as_array()
        .map(|blocks| {
            blocks
                .iter()
                .filter(|b| b["type"].as_str().is_none_or(|t| t == "text"))
                .filter_map(|b| b["text"].as_str())
                .collect::<Vec<_>>()
                .join("")
        })
        .unwrap_or_default();
    let content = joined.trim();
    let cut = v["stop_reason"].as_str() == Some("max_tokens");
    if content.is_empty() {
        return Err(if v["stop_reason"].as_str() == Some("refusal") {
            "model từ chối trả lời (stop_reason=refusal)".to_string()
        } else if cut {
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

/// A web page that a search answer is based on.
#[derive(Debug, PartialEq, Clone)]
pub struct Source {
    pub title: String,
    pub url: String,
}

pub struct SearchReply {
    pub text: String,
    pub sources: Vec<Source>,
    /// How many searches the model actually ran (0 if it answered without searching).
    pub searches: u32,
    pub usage: Usage,
    /// The model that actually answered (may be the fallback).
    pub model: String,
}

/// Answer with the provider's own server-side web search: DeepSeek's `deepseek_web_search`
/// ("openai" kind) or Anthropic's `web_search` tool ("anthropic" kind).
pub fn chat_with_search(
    p: &Provider,
    model: &str,
    msgs: &[Msg],
    max_tokens: u32,
) -> Result<SearchReply, String> {
    match p.kind.as_str() {
        "anthropic" => anthropic_search(p, model, msgs, max_tokens),
        _ => deepseek_search(p, model, msgs, max_tokens),
    }
}

/// Most searches Claude may run for one question; each adds roughly 15k input tokens.
const CLAUDE_MAX_SEARCHES: u32 = 2;

fn anthropic_search(
    p: &Provider,
    model: &str,
    msgs: &[Msg],
    max_tokens: u32,
) -> Result<SearchReply, String> {
    let url = format!("{}/v1/messages", p.base_url.trim_end_matches('/'));
    let mut body = anthropic_body(model, msgs, max_tokens);
    body["tools"] = json!([{
        "type": "web_search_20250305",
        "name": "web_search",
        "max_uses": CLAUDE_MAX_SEARCHES,
    }]);
    let v: Value = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(120))
        .build()
        .post(&url)
        .set("x-api-key", &p.api_key)
        .set("anthropic-version", "2023-06-01")
        .send_json(body)
        .map_err(http_err)?
        .into_json()
        .map_err(|e| e.to_string())?;
    let text = parse_anthropic_reply(&v)?;
    let (sources, searches) = parse_anthropic_search_meta(&v);
    Ok(SearchReply {
        text,
        sources,
        searches,
        usage: Usage {
            input: v["usage"]["input_tokens"].as_u64().unwrap_or(0),
            output: v["usage"]["output_tokens"].as_u64().unwrap_or(0),
        },
        model: model.to_string(),
    })
}

/// Pages Claude cited (else the pages it found) and how many searches it ran.
fn parse_anthropic_search_meta(v: &Value) -> (Vec<Source>, u32) {
    let blocks = v["content"].as_array().cloned().unwrap_or_default();
    let mut sources: Vec<Source> = vec![];
    for b in &blocks {
        for c in b["citations"].as_array().into_iter().flatten() {
            push_source(
                &mut sources,
                c["url"].as_str().unwrap_or(""),
                c["title"].as_str().unwrap_or(""),
            );
        }
    }
    if sources.is_empty() {
        for b in blocks
            .iter()
            .filter(|b| b["type"] == "web_search_tool_result")
        {
            // an error comes back as an object instead of a list
            for r in b["content"].as_array().into_iter().flatten() {
                push_source(
                    &mut sources,
                    r["url"].as_str().unwrap_or(""),
                    r["title"].as_str().unwrap_or(""),
                );
            }
        }
    }
    sources.truncate(MAX_SOURCES);
    let searches = v["usage"]["server_tool_use"]["web_search_requests"]
        .as_u64()
        .unwrap_or(0) as u32;
    (sources, searches)
}

/// Chat with DeepSeek's server-side web search (`deepseek_web_search`). Thinking is switched off:
/// with it on, the model may run up to ~20 searches per question.
fn deepseek_search(
    p: &Provider,
    model: &str,
    msgs: &[Msg],
    max_tokens: u32,
) -> Result<SearchReply, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(120))
        .build();
    let url = format!("{}/chat/completions", p.base_url.trim_end_matches('/'));
    let m: Vec<Value> = msgs
        .iter()
        .map(|m| json!({"role": m.role, "content": m.content}))
        .collect();
    let body = json!({
        "model": model,
        "messages": m,
        "max_tokens": max_tokens,
        "thinking": {"type": "disabled"},
        "tools": [{"type": "deepseek_web_search"}],
    });
    let v: Value = agent
        .post(&url)
        .set("Authorization", &format!("Bearer {}", p.api_key))
        .send_json(body)
        .map_err(http_err)?
        .into_json()
        .map_err(|e| e.to_string())?;
    let text = parse_openai_reply(&v)?;
    let (sources, searches) = parse_search_meta(&v);
    Ok(SearchReply {
        text,
        sources,
        searches,
        usage: openai_usage(&v),
        model: model.to_string(),
    })
}

const MAX_SOURCES: usize = 5;

/// Add a cited page, cleaned and without duplicates.
fn push_source(sources: &mut Vec<Source>, url: &str, title: &str) {
    // some results carry a meaningless "#1" suffix
    let url = match url.rsplit_once('#') {
        Some((head, tail)) if !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit()) => head,
        _ => url,
    };
    if url.is_empty() || sources.iter().any(|s| s.url == url) {
        return;
    }
    let title = if title.trim().is_empty() {
        url
    } else {
        title.trim()
    };
    sources.push(Source {
        title: title.to_string(),
        url: url.to_string(),
    });
}

/// The citations and the number of searches of a web-search reply.
fn parse_search_meta(v: &Value) -> (Vec<Source>, u32) {
    let msg = &v["choices"][0]["message"];
    let mut sources: Vec<Source> = vec![];
    for a in msg["annotations"].as_array().into_iter().flatten() {
        let c = if a["url_citation"].is_object() {
            &a["url_citation"]
        } else {
            a
        };
        push_source(
            &mut sources,
            c["url"].as_str().unwrap_or(""),
            c["title"].as_str().unwrap_or(""),
        );
    }
    if sources.is_empty() {
        for step in msg["server_tool_calls"].as_array().into_iter().flatten() {
            for call in step["calls"].as_array().into_iter().flatten() {
                for s in call["sources"].as_array().into_iter().flatten() {
                    push_source(
                        &mut sources,
                        s["url"].as_str().unwrap_or(""),
                        s["title"].as_str().unwrap_or(""),
                    );
                }
            }
        }
    }
    sources.truncate(MAX_SOURCES);
    let searches = v["usage"]["server_tool_use"]["tool_search"]
        .as_u64()
        .map(|n| n as u32)
        .unwrap_or_else(|| {
            msg["server_tool_calls"]
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|st| st["calls"].as_array().into_iter().flatten())
                .filter(|c| matches!(c["kind"].as_str(), Some("search" | "deep_search")))
                .count() as u32
        });
    (sources, searches)
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "calls the real Anthropic API with the claude key in config.json"]
    fn live_claude_retries_when_thinking_eats_the_budget() {
        let cfg = crate::config::Config::load("config.json").expect("config.json");
        let p = cfg
            .providers
            .get("claude")
            .expect("provider claude")
            .clone();
        // medium effort with a budget too small to finish thinking: the first try comes back
        // with no text, the retry (double the budget) must produce an answer
        let budget: u32 = std::env::var("RETRY_TEST_BUDGET")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(600);
        // a long, demanding question: the model thinks first (a short one is answered directly)
        let q = "Giải thích chi tiết sự khác nhau giữa TCP và UDP, khi nào nên dùng cái nào, \
                 kèm ví dụ thực tế và lưu ý khi triển khai trên router OpenWrt.";
        let (text, usage) = chat_usage(
            &p,
            "claude-haiku-5-5",
            &[Msg::new("user", q)],
            budget,
            Some("medium"),
        )
        .expect("answer after retry");
        println!(
            "TEXT {} ký tự | TOKENS {} ra",
            text.chars().count(),
            usage.output
        );
        assert!(!text.trim().is_empty());
    }

    #[test]
    #[ignore = "calls the real Anthropic API with the claude key in config.json"]
    fn live_claude_answers_through_the_anthropic_path() {
        let cfg = crate::config::Config::load("config.json").expect("config.json");
        let mut p = cfg
            .providers
            .get("claude")
            .expect("provider claude")
            .clone();
        p.enabled = true; // only this test; the bot itself still obeys the config
        let model =
            std::env::var("CLAUDE_TEST_MODEL").unwrap_or_else(|_| "claude-haiku-5-5".into());
        // a technical question: models that think first return a thinking block before the text
        let q = "Tại sao DNS thường dùng UDP cổng 53 mà không phải TCP? Trả lời trong 2 câu.";
        let msgs = [Msg::new("user", q)];
        let (text, usage) =
            chat_usage(&p, &model, &msgs, 4096, Some("medium")).expect("claude call");
        println!(
            "MODEL: {model}\nREPLY: {text}\nTOKENS: {} vào + {} ra",
            usage.input, usage.output
        );
        assert!(!text.trim().is_empty());
    }

    #[test]
    #[ignore = "calls the real Anthropic API; TEST_IMAGE = path of a JPEG"]
    fn live_claude_reads_a_photo() {
        let path = std::env::var("TEST_IMAGE").expect("TEST_IMAGE");
        let bytes = std::fs::read(path).expect("image file");
        let cfg = crate::config::Config::load("config.json").expect("config.json");
        let mut p = cfg
            .providers
            .get("claude")
            .expect("provider claude")
            .clone();
        p.enabled = true;
        let msgs = [Msg::with_image(
            "user",
            "Trong ảnh có hình gì, màu gì? Trả lời một câu.",
            Some(Image::new("image/jpeg", &bytes)),
        )];
        let (text, u) = chat_usage(&p, "claude-haiku-5-5", &msgs, 2048, Some("low")).expect("call");
        println!("REPLY: {text}\nTOKENS: {} vào + {} ra", u.input, u.output);
        assert!(!text.trim().is_empty());
    }

    use super::*;

    fn search_reply_json() -> Value {
        json!({
            "choices": [{"finish_reason": "stop", "message": {
                "role": "assistant",
                "content": "Bitcoin khoảng 59.700 USD.",
                "annotations": [
                    {"type": "url_citation", "url_citation": {"url": "https://a.example/x#1", "title": "Bài A", "start_index": 0, "end_index": 10}},
                    {"type": "url_citation", "url_citation": {"url": "https://a.example/x", "title": "Bài A (trùng)", "start_index": 0, "end_index": 10}},
                    {"type": "url_citation", "url_citation": {"url": "https://b.example/y?q=1#section", "title": "", "start_index": 0, "end_index": 10}}
                ],
                "server_tool_calls": [{"index": 0, "calls": [
                    {"kind": "search", "status": "completed", "sources": [{"type": "url", "url": "https://c.example", "title": "C"}]}
                ]}]
            }}],
            "usage": {"prompt_tokens": 6344, "server_tool_use": {"tool_search": 2, "tool_fetch": 0}}
        })
    }

    #[test]
    fn citations_are_read_cleaned_and_deduplicated() {
        let (src, n) = parse_search_meta(&search_reply_json());
        assert_eq!(n, 2);
        assert_eq!(
            src,
            vec![
                Source {
                    title: "Bài A".into(),
                    url: "https://a.example/x".into()
                },
                // empty title falls back to the url; a non-numeric #fragment is kept
                Source {
                    title: "https://b.example/y?q=1#section".into(),
                    url: "https://b.example/y?q=1#section".into()
                },
            ]
        );
        assert_eq!(
            parse_openai_reply(&search_reply_json()).unwrap(),
            "Bitcoin khoảng 59.700 USD."
        );
    }

    #[test]
    fn sources_fall_back_to_the_tool_calls_and_are_capped() {
        let mut v = search_reply_json();
        v["choices"][0]["message"]["annotations"] = json!([]);
        let (src, _) = parse_search_meta(&v);
        assert_eq!(
            src,
            vec![Source {
                title: "C".into(),
                url: "https://c.example".into()
            }]
        );
        let many: Vec<Value> = (0..20)
            .map(|i| json!({"type": "url_citation", "url_citation": {"url": format!("https://s{i}.example"), "title": format!("S{i}")}}))
            .collect();
        v["choices"][0]["message"]["annotations"] = json!(many);
        assert_eq!(parse_search_meta(&v).0.len(), MAX_SOURCES);
    }

    #[test]
    fn a_reply_without_search_has_no_sources_and_zero_searches() {
        let v = json!({"choices": [{"finish_reason": "stop", "message": {"content": "Xin chào"}}], "usage": {"prompt_tokens": 10}});
        assert_eq!(parse_search_meta(&v), (vec![], 0));
    }

    #[test]
    fn search_count_falls_back_to_counting_search_calls() {
        let mut v = search_reply_json();
        v["usage"] = json!({});
        assert_eq!(parse_search_meta(&v).1, 1);
    }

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
    fn claude_search_reads_citations_then_results_and_counts_searches() {
        let cited = json!({"content":[
            {"type":"server_tool_use","name":"web_search","input":{"query":"q"}},
            {"type":"web_search_tool_result","content":[
                {"type":"web_search_result","title":"R1","url":"https://r1.example"}]},
            {"type":"text","text":"a "},
            {"type":"text","text":"b","citations":[
                {"type":"web_search_result_location","url":"https://c.example","title":"C"},
                {"type":"web_search_result_location","url":"https://c.example","title":"C"}]}],
            "usage":{"server_tool_use":{"web_search_requests":1}}});
        let (s, n) = parse_anthropic_search_meta(&cited);
        assert_eq!(n, 1);
        assert_eq!(
            s,
            vec![Source {
                title: "C".into(),
                url: "https://c.example".into()
            }]
        );
        // no citations: fall back to the pages found
        let found = json!({"content":[
            {"type":"web_search_tool_result","content":[
                {"title":"R1","url":"https://r1.example"}]},
            {"type":"text","text":"x"}],"usage":{}});
        let (s, n) = parse_anthropic_search_meta(&found);
        assert_eq!((s[0].url.as_str(), n), ("https://r1.example", 0));
        // an error result is an object, not a list: no sources, no crash
        let err = json!({"content":[
            {"type":"web_search_tool_result","content":{"type":"web_search_tool_result_error","error_code":"max_uses_exceeded"}}]});
        assert!(parse_anthropic_search_meta(&err).0.is_empty());
    }

    #[test]
    fn running_out_of_tokens_before_any_text_is_retried_once_with_more_room() {
        let only_thinking =
            json!({"content":[{"type":"thinking","thinking":"hmm"}],"stop_reason":"max_tokens"});
        let err = parse_anthropic_reply(&only_thinking).unwrap_err();
        assert!(is_out_of_tokens(&err));
        // other failures are not retried
        let refused = json!({"content":[],"stop_reason":"refusal"});
        assert!(!is_out_of_tokens(
            &parse_anthropic_reply(&refused).unwrap_err()
        ));
        assert!(!is_out_of_tokens("HTTP 400: bad request"));
        assert_eq!(retry_budget(2048), Some(4096));
        assert_eq!(retry_budget(10_000), Some(16_000));
        assert_eq!(retry_budget(16_000), None);
        assert_eq!(retry_budget(u32::MAX), None);
    }

    #[test]
    fn base64_matches_the_standard_examples() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn a_photo_becomes_image_and_text_blocks_for_claude_only() {
        let img = Image::new("image/jpeg", b"foo");
        let msgs = [
            Msg::new("system", "s"),
            Msg::with_image("user", "ảnh gì đây?", Some(img)),
        ];
        let body = anthropic_body("m", &msgs, 100);
        let c = &body["messages"][0]["content"];
        assert_eq!(c[0]["type"], "image");
        assert_eq!(c[0]["source"]["media_type"], "image/jpeg");
        assert_eq!(c[0]["source"]["data"], "Zm9v");
        assert_eq!(c[1]["text"], "ảnh gì đây?");
        // a plain message stays a plain string
        let plain = anthropic_body("m", &[Msg::new("user", "hi")], 100);
        assert_eq!(plain["messages"][0]["content"], "hi");
    }

    #[test]
    fn anthropic_replies_follow_the_same_rules() {
        let ok = json!({"content":[{"text":" hi "}],"stop_reason":"end_turn"});
        assert_eq!(parse_anthropic_reply(&ok).unwrap(), "hi");
        let cut = json!({"content":[{"text":"abc"}],"stop_reason":"max_tokens"});
        assert!(parse_anthropic_reply(&cut).unwrap().contains("bị cắt"));
        assert!(parse_anthropic_reply(&json!({"content":[]})).is_err());
        // a thinking block before the answer must be skipped
        let thinking = json!({"content":[
            {"type":"thinking","thinking":"hmm","signature":"x"},
            {"type":"text","text":"xin "},{"type":"text","text":"chào"}],"stop_reason":"end_turn"});
        assert_eq!(parse_anthropic_reply(&thinking).unwrap(), "xin chào");
        // only thinking and no answer (budget spent thinking) is a clear error, not garbage
        let only =
            json!({"content":[{"type":"thinking","thinking":"hmm"}],"stop_reason":"max_tokens"});
        let refused = json!({"content":[],"stop_reason":"refusal"});
        assert!(parse_anthropic_reply(&refused)
            .unwrap_err()
            .contains("từ chối"));
        assert!(parse_anthropic_reply(&only)
            .unwrap_err()
            .contains("max_tokens"));
    }
}
