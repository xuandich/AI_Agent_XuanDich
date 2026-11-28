use crate::config::Config;
use crate::llm::{self, Msg};

const CLASSIFY_PROMPT: &str = "Classify the user's NEW message into exactly one label:\n\
casual: greetings, thanks, very short small talk\n\
social: everyday life, opinions, general chat, simple questions\n\
technical: code, debugging, sysadmin, networking, math\n\
research: deep analysis, long reasoning, comparisons, multi-step research\n\
If a previous exchange is shown and the new message is a follow-up to it (short, refers to \
\"it\", \"that\", \"the second one\", asks to continue or explain more), choose the label that fits \
the topic of the conversation, not the length of the new message. \
Reply with ONLY the label.";

/// How much of the previous exchange the classifier gets to see (chars per side).
const PRIOR_CHARS: usize = 200;

/// The most recent user/assistant exchange, used only as classification context.
pub struct Prior {
    pub tier: String,
    pub user: String,
    pub assistant: String,
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let t: String = s.chars().take(n).collect();
        format!("{t}…")
    }
}

fn build_prompt(text: &str, prior: Option<&Prior>) -> Vec<Msg> {
    let mut msgs = vec![Msg::new("system", CLASSIFY_PROMPT)];
    let user = match prior {
        Some(p) => {
            let label = if p.tier.is_empty() { String::new() } else { format!(" (was classified: {})", p.tier) };
            format!(
                "Previous exchange{label}:\nuser: {}\nassistant: {}\n\nNEW message:\n{}",
                truncate(&p.user, PRIOR_CHARS),
                truncate(&p.assistant, PRIOR_CHARS),
                text
            )
        }
        None => text.to_string(),
    };
    msgs.push(Msg::new("user", &user));
    msgs
}

fn parse_label(reply: &str) -> &'static str {
    let r = reply.to_lowercase();
    for label in ["research", "technical", "casual", "social"] {
        if r.contains(label) {
            return label;
        }
    }
    "social"
}

/// Returns one of: casual | social | technical | research.
pub fn classify(cfg: &Config, text: &str, prior: Option<&Prior>) -> String {
    // Cheap heuristics first: saves a classification call and Cloudflare free quota.
    if text.contains("```") {
        return "technical".into();
    }
    let (p, model) = cfg.resolve("classify");
    match llm::chat(p, model, &build_prompt(text, prior), 512) {
        Ok(r) => parse_label(&r).into(),
        Err(e) => {
            eprintln!("classify lỗi ({e}), dùng 'social'");
            "social".into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prior() -> Prior {
        Prior { tier: "technical".into(), user: "làm sao đổi IP router?".into(), assistant: "Vào Network > Interfaces".into() }
    }

    #[test]
    fn prompt_without_prior_is_just_the_text() {
        let m = build_prompt("hi", None);
        assert_eq!(m.len(), 2);
        assert_eq!(m[1].content, "hi");
    }

    #[test]
    fn prompt_with_prior_includes_previous_exchange_and_tier() {
        let m = build_prompt("còn cái thứ hai?", Some(&prior()));
        let u = &m[1].content;
        assert!(u.contains("was classified: technical"));
        assert!(u.contains("làm sao đổi IP router?"));
        assert!(u.contains("Vào Network > Interfaces"));
        assert!(u.ends_with("NEW message:\ncòn cái thứ hai?"));
    }

    #[test]
    fn legacy_entry_without_tier_omits_the_label() {
        let mut p = prior();
        p.tier = String::new();
        assert!(!build_prompt("x", Some(&p))[1].content.contains("was classified"));
    }

    #[test]
    fn long_previous_messages_are_truncated() {
        let mut p = prior();
        p.assistant = "a".repeat(1000);
        let u = build_prompt("x", Some(&p))[1].content.clone();
        assert!(u.chars().count() < 600);
        assert!(u.contains('…'));
    }

    #[test]
    fn parse_label_handles_noise_and_defaults_to_social() {
        assert_eq!(parse_label("technical"), "technical");
        assert_eq!(parse_label("  Label: RESEARCH.\n"), "research");
        assert_eq!(parse_label("casual"), "casual");
        assert_eq!(parse_label("???"), "social");
    }
}
