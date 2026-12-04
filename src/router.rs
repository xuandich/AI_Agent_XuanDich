use crate::config::Config;
use crate::llm::{self, Msg};

const CLASSIFY_PROMPT: &str =
    "Classify the user's NEW message. Reply with exactly four words: LABEL TOPIC CODE SEARCH.\n\n\
LABEL is one of:\n\
casual: greetings, thanks, very short small talk, and questions about the assistant itself \
(who or what are you, what can you do, your name)\n\
social: everyday life, opinions, general chat, simple questions\n\
technical: code, debugging, sysadmin, networking, math\n\
research: deep analysis, long reasoning, comparisons, multi-step research\n\
For a follow-up, choose the LABEL that fits the topic of the conversation, not the length of the \
new message.\n\n\
TOPIC is the id number of the existing topic the new message belongs to, or `new`.\n\
A follow-up counts as part of its topic even when it is short and only says \"it\", \"that\", \
\"the second one\" or asks to continue or explain more. If the new message continues the previous \
exchange, answer that exchange's topic id.\n\
A message that points back (\"again\", \"back to\", \"the part about …\", \"that thing\") belongs to \
the listed topic it refers to, which may be older than the previous exchange. Use the hint after \
each title to find it.\n\
Answer `new` ONLY when the message is clearly about a different subject than every listed topic. \
When in doubt between an existing topic and `new`, choose the existing topic. If no topics are \
listed, answer `new`.\n\n\
CODE is `code` ONLY if the user explicitly asks to be given code in this message: write, fix or \
show code, a script, a snippet, a function, a code example, or the exact command to type. \
Otherwise `nocode`. Naming a programming language or tool does not by itself make it a code \
request. A question that merely could be solved with code (\"how do I...\", \"why does...\", \
\"what is...\") is `nocode`; so is asking to explain or review code. Pasting code and asking to fix \
or change it is `code`.\n\n\
SEARCH is `search` ONLY if answering well needs current information from the internet that the \
assistant cannot know: news, today's prices or rates, weather, sports scores, recent events or \
releases, \"latest\", \"today\", \"now\", \"this week\", or an explicit request to look something up \
online. Otherwise `nosearch`: stable knowledge, explanations, coding, math, creative writing, \
personal chat, anything about the conversation itself, and follow-ups that need no new facts.\n\n\
Example replies: `technical 3 nocode nosearch`, `technical new code nosearch`, \
`social new nocode search`.";

/// How much of the previous exchange the classifier gets to see (chars per side).
const PRIOR_CHARS: usize = 200;
/// Topic titles are shortened to this many chars in the list shown to the classifier.
const TOPIC_TITLE_CHARS: usize = 170;

/// The most recent user/assistant exchange, used only as classification context.
pub struct Prior {
    pub tier: String,
    pub user: String,
    pub assistant: String,
    /// Topic id of that exchange; 0 if it had none.
    pub topic: u32,
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let t: String = s.chars().take(n).collect();
        format!("{t}…")
    }
}

/// Longest new message sent to the classifier. Pasted code can be huge, and the request itself is
/// usually at the start or the end, so keep both ends.
const NEW_MSG_CHARS: usize = 1500;

fn truncate_middle(s: &str, n: usize) -> String {
    let len = s.chars().count();
    if len <= n {
        return s.to_string();
    }
    let half = n / 2;
    let head: String = s.chars().take(half).collect();
    let tail: String = s.chars().skip(len - half).collect();
    format!("{head}\n[…]\n{tail}")
}

fn build_prompt(text: &str, prior: Option<&Prior>, topics: &[(u32, String)]) -> Vec<Msg> {
    let text = truncate_middle(text, NEW_MSG_CHARS);
    let mut parts: Vec<String> = vec![];
    if !topics.is_empty() {
        let lines: Vec<String> = topics
            .iter()
            .map(|(id, title)| format!("{id}: {}", truncate(title, TOPIC_TITLE_CHARS)))
            .collect();
        parts.push(format!(
            "Existing topics (id: title):\n{}",
            lines.join("\n")
        ));
    }
    if let Some(p) = prior {
        let mut info = vec![];
        if p.topic != 0 {
            info.push(format!("topic {}", p.topic));
        }
        if !p.tier.is_empty() {
            info.push(format!("was classified: {}", p.tier));
        }
        let label = if info.is_empty() {
            String::new()
        } else {
            format!(" ({})", info.join(", "))
        };
        parts.push(format!(
            "Previous exchange{label}:\nuser: {}\nassistant: {}",
            truncate(&p.user, PRIOR_CHARS),
            truncate(&p.assistant, PRIOR_CHARS),
        ));
    }
    let user = if parts.is_empty() {
        text
    } else {
        format!("{}\n\nNEW message:\n{text}", parts.join("\n\n"))
    };
    vec![Msg::new("system", CLASSIFY_PROMPT), Msg::new("user", &user)]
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

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum TopicChoice {
    Existing(u32),
    New,
}

/// Which topic the reply picked: a listed id, or `new`. Anything unclear (no answer, an id that
/// is not in the list, the old `same`) falls back to the previous exchange's topic, because
/// keeping the conversation context is the safe mistake.
fn parse_topic(reply: &str, valid: &[u32], last: Option<u32>) -> TopicChoice {
    let lower = reply.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    if let Some(id) = words
        .iter()
        .filter_map(|w| w.parse::<u32>().ok())
        .find(|id| valid.contains(id))
    {
        return TopicChoice::Existing(id);
    }
    if words.contains(&"new") {
        return TopicChoice::New;
    }
    last.map_or(TopicChoice::New, TopicChoice::Existing)
}

/// True only if the reply says the user explicitly asked for code. Anything unclear means
/// "no": the whole point is to not spend tokens on code nobody asked for.
fn parse_code(reply: &str) -> bool {
    reply
        .to_lowercase()
        .split(|c: char| !c.is_alphabetic())
        .any(|w| w == "code")
}

/// True only if the reply asks for an internet search. Anything unclear means "no": a search costs
/// about 10k tokens, and the user is asked before one is run anyway.
fn parse_search(reply: &str) -> bool {
    reply
        .to_lowercase()
        .split(|c: char| !c.is_alphabetic())
        .any(|w| w == "search")
}

/// Memory jobs (compaction, fact cleanup) are rare and worth a better model: the `memory` tier
/// first when it is configured, then the classify chain if that call fails.
pub fn chat_for_memory(cfg: &Config, msgs: &[Msg], min_tokens: u32) -> Result<String, String> {
    if let Some((p, model, effort, max)) = cfg.memory_tier() {
        match llm::chat_usage(p, model, msgs, max.max(min_tokens), effort) {
            Ok((text, _)) => return Ok(text),
            Err(e) => eprintln!("memory lỗi ({e}), thử chuỗi classify"),
        }
    }
    chat_with_backups(cfg, msgs, min_tokens)
}

pub struct Classification {
    /// casual | social | technical | research
    pub tier: String,
    /// Which existing topic the message continues, or a new one.
    pub topic: TopicChoice,
    /// The user explicitly asked for code; otherwise the model must not volunteer any.
    pub wants_code: bool,
    /// The question needs current information from the internet.
    pub wants_search: bool,
}

/// A call on the `classify` tier; if it fails (e.g. a 429), the backups are tried in order.
/// `min_tokens` raises the output budget for longer jobs such as memory compaction.
pub fn chat_with_backups(cfg: &Config, msgs: &[Msg], min_tokens: u32) -> Result<String, String> {
    let (p, model) = cfg.resolve("classify");
    let budget = cfg.max_tokens("classify").max(min_tokens);
    let mut res = llm::chat(p, model, msgs, budget);
    for (bp, bm, effort, max) in cfg.classify_backups() {
        let Err(e) = &res else { break };
        eprintln!("classify lỗi ({e}), thử backup {bm}");
        res = llm::chat_usage(bp, bm, msgs, max.max(min_tokens), effort).map(|(t, _)| t);
    }
    res
}

/// One cheap call decides the tier, the topic, and whether the user explicitly asked for code.
/// `topics` is the user's current (id, title) list.
pub fn classify(
    cfg: &Config,
    text: &str,
    prior: Option<&Prior>,
    topics: &[(u32, String)],
) -> Classification {
    let valid: Vec<u32> = topics.iter().map(|t| t.0).collect();
    let last = prior.map(|p| p.topic).filter(|t| valid.contains(t));
    let msgs = build_prompt(text, prior, topics);
    let res = chat_with_backups(cfg, &msgs, 0);
    match res {
        Ok(r) => Classification {
            tier: parse_label(&r).into(),
            topic: parse_topic(&r, &valid, last),
            wants_code: parse_code(&r),
            wants_search: parse_search(&r),
        },
        Err(e) => {
            eprintln!("classify lỗi ({e}), dùng 'social'");
            Classification {
                tier: "social".into(),
                topic: last.map_or(TopicChoice::New, TopicChoice::Existing),
                wants_code: false,
                wants_search: false,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prior() -> Prior {
        Prior {
            tier: "technical".into(),
            user: "làm sao đổi IP router?".into(),
            assistant: "Vào Network > Interfaces".into(),
            topic: 3,
        }
    }

    fn topics() -> Vec<(u32, String)> {
        vec![
            (3, "làm sao đổi IP router?".into()),
            (5, "công thức nấu phở".into()),
        ]
    }

    #[test]
    fn prompt_without_prior_or_topics_is_just_the_text() {
        let m = build_prompt("hi", None, &[]);
        assert_eq!(m.len(), 2);
        assert_eq!(m[1].content, "hi");
    }

    #[test]
    fn prompt_includes_previous_exchange_with_its_topic_and_tier() {
        let m = build_prompt("còn cái thứ hai?", Some(&prior()), &[]);
        let u = &m[1].content;
        assert!(u.contains("(topic 3, was classified: technical)"));
        assert!(u.contains("làm sao đổi IP router?"));
        assert!(u.contains("Vào Network > Interfaces"));
        assert!(u.ends_with("NEW message:\ncòn cái thứ hai?"));
    }

    #[test]
    fn prompt_lists_existing_topics_with_ids() {
        let m = build_prompt("x", Some(&prior()), &topics());
        let u = &m[1].content;
        assert!(u.starts_with(
            "Existing topics (id: title):\n3: làm sao đổi IP router?\n5: công thức nấu phở"
        ));
        assert!(u.contains("Previous exchange"));
        // topics alone, no previous exchange
        let u = &build_prompt("x", None, &topics())[1].content;
        assert!(u.contains("5: công thức nấu phở") && u.ends_with("NEW message:\nx"));
    }

    #[test]
    fn legacy_entry_without_tier_or_topic_omits_the_label() {
        let mut p = prior();
        p.tier = String::new();
        p.topic = 0;
        let u = &build_prompt("x", Some(&p), &[])[1].content;
        assert!(!u.contains("was classified") && !u.contains("(topic"));
    }

    #[test]
    fn long_previous_messages_are_truncated() {
        let mut p = prior();
        p.assistant = "a".repeat(1000);
        let u = build_prompt("x", Some(&p), &[])[1].content.clone();
        assert!(u.chars().count() < 600);
        assert!(u.contains('…'));
    }

    #[test]
    fn long_new_messages_keep_both_ends_for_the_classifier() {
        let text = format!("sửa giúp: {}{}", "x".repeat(5000), " — đây là yêu cầu cuối");
        let u = build_prompt(&text, None, &[])[1].content.clone();
        assert!(u.chars().count() < 1700);
        assert!(u.starts_with("sửa giúp") && u.ends_with("yêu cầu cuối"));
        assert!(u.contains("[…]"));
        assert_eq!(truncate_middle("ngắn", 100), "ngắn");
    }

    #[test]
    fn prompt_asks_for_label_topic_and_code() {
        let m = build_prompt("x", None, &[]);
        assert!(m[0].content.contains("LABEL TOPIC CODE"));
        assert!(m[0].content.contains("When in doubt"));
        assert!(m[0].content.contains("`nocode`"));
    }

    #[test]
    fn parse_label_handles_noise_and_defaults_to_social() {
        assert_eq!(parse_label("technical"), "technical");
        assert_eq!(parse_label("  Label: RESEARCH.\n"), "research");
        assert_eq!(parse_label("casual"), "casual");
        assert_eq!(parse_label("???"), "social");
    }

    #[test]
    fn parse_topic_picks_a_listed_id_or_new() {
        let valid = [3, 5];
        assert_eq!(
            parse_topic("technical 5 nocode", &valid, Some(3)),
            TopicChoice::Existing(5)
        );
        assert_eq!(
            parse_topic("social NEW code", &valid, Some(3)),
            TopicChoice::New
        );
        assert_eq!(
            parse_topic("`technical` `3` `nocode`", &valid, None),
            TopicChoice::Existing(3)
        );
        // 'new' must be a whole word
        assert_eq!(parse_topic("renewal knew", &valid, None), TopicChoice::New); // no id, no 'new' -> last (None) -> New
        assert_eq!(
            parse_topic("renewal knew", &valid, Some(3)),
            TopicChoice::Existing(3)
        );
    }

    #[test]
    fn unclear_topic_answers_fall_back_to_the_previous_topic() {
        let valid = [3, 5];
        // an id that is not in the list, the old "same", or nothing at all
        assert_eq!(
            parse_topic("technical 99 nocode", &valid, Some(5)),
            TopicChoice::Existing(5)
        );
        assert_eq!(
            parse_topic("technical same nocode", &valid, Some(3)),
            TopicChoice::Existing(3)
        );
        assert_eq!(
            parse_topic("???", &valid, Some(3)),
            TopicChoice::Existing(3)
        );
        assert_eq!(parse_topic("???", &[], None), TopicChoice::New);
    }

    #[test]
    fn a_valid_id_wins_over_a_stray_new() {
        assert_eq!(
            parse_topic("new 3 nocode", &[3], None),
            TopicChoice::Existing(3)
        );
    }

    #[test]
    fn parse_code_needs_an_explicit_code_word() {
        assert!(parse_code("technical new code"));
        assert!(parse_code("Technical 3 `CODE`."));
        assert!(!parse_code("technical 3 nocode"));
        assert!(!parse_code("technical same"));
        assert!(!parse_code("???"));
        // whole-word only: "nocode", "decode", "codec" must not count
        assert!(!parse_code("decode codec nocode"));
    }

    #[test]
    fn parse_search_needs_the_whole_word() {
        assert!(parse_search("social new nocode search"));
        assert!(parse_search("Social NEW `nocode` `SEARCH`."));
        assert!(!parse_search("technical 3 nocode nosearch"));
        assert!(!parse_search("research 3 nocode nosearch")); // the label 'research' is not a search
        assert!(!parse_search("???"));
        assert_eq!(parse_label("research 3 nocode nosearch"), "research");
        assert!(parse_search("research 3 nocode search"));
    }

    #[test]
    fn prompt_asks_for_four_words_including_search() {
        let m = build_prompt("x", None, &[]);
        assert!(m[0].content.contains("LABEL TOPIC CODE SEARCH"));
        assert!(m[0].content.contains("`nosearch`"));
    }

    #[test]
    fn label_topic_and_code_are_parsed_independently() {
        let r = "technical 3 code";
        assert_eq!(parse_label(r), "technical");
        assert_eq!(parse_topic(r, &[3], None), TopicChoice::Existing(3));
        assert!(parse_code(r));
        let r = "social new nocode";
        assert_eq!(parse_label(r), "social");
        assert_eq!(parse_topic(r, &[3], Some(3)), TopicChoice::New);
        assert!(!parse_code(r));
    }

    /// Live check of the labels: `cargo test live_labels -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_labels() {
        let path = std::env::var("TEST_CONFIG").unwrap_or("config.json".into());
        let cfg = Config::load(&path).expect("config");
        let cases = [
            ("bạn là ai? hay là cái gì?", "casual"),
            ("mày tên gì", "casual"),
            ("bạn làm được những gì?", "casual"),
            ("hi", "casual"),
            ("cảm ơn nha", "casual"),
            ("thủ đô của Pháp là gì?", "social"),
            ("nên ăn gì để giảm cân?", "social"),
            ("cài OpenWrt trên router thế nào?", "technical"),
            (
                "so sánh sâu kinh tế Mỹ và Trung Quốc 10 năm tới",
                "research",
            ),
        ];
        let mut bad = 0;
        for (q, want) in cases {
            let c = classify(&cfg, q, None, &[]);
            println!("{q:55} -> {} (muốn {want})", c.tier);
            if c.tier != want {
                bad += 1;
            }
        }
        println!("sai: {bad}/{}", cases.len());
        // a message pointing back at an older topic must pick that topic, not the latest one
        let topics = vec![
            (
                44,
                "đánh giá Router Cisco 2801 — Cisco 2801 là router đời cũ".to_string(),
            ),
            (
                41,
                "Ubuntu NPAPI Browser Support — Người dùng cài Pale Moon để chạy plugin NPAPI"
                    .to_string(),
            ),
        ];
        let prior = Prior {
            tier: "technical".into(),
            user: "vậy có nên dùng không?".into(),
            assistant: "Tùy bạn dùng để làm gì, học CCNA thì nên.".into(),
            topic: 44,
        };
        let c = classify(
            &cfg,
            "tư vấn lại cho tôi phần trình duyệt và plugin",
            Some(&prior),
            &topics,
        );
        println!("quay lại chủ đề cũ -> {:?} (muốn Existing(41))", c.topic);
    }

    // ----- fallback chains, against a throwaway local HTTP server -----

    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// Read one HTTP request completely (headers and body) so the reply is not cut off by a reset.
    fn read_request(s: &mut TcpStream) {
        let (mut buf, mut chunk) = (Vec::new(), [0u8; 1024]);
        loop {
            let n = s.read(&mut chunk).unwrap_or(0);
            if n == 0 {
                return;
            }
            buf.extend_from_slice(&chunk[..n]);
            let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
                continue;
            };
            let head = String::from_utf8_lossy(&buf[..end]).to_lowercase();
            let len = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if buf.len() >= end + 4 + len {
                return;
            }
        }
    }

    /// An OpenAI-style server that answers its requests, in order, with the given (status, text).
    /// Returns its base URL and a counter of the requests it served.
    fn mock_server(replies: Vec<(u16, &'static str)>) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&hits);
        std::thread::spawn(move || {
            for (status, text) in replies {
                let Ok((mut s, _)) = listener.accept() else {
                    return;
                };
                read_request(&mut s);
                counter.fetch_add(1, Ordering::SeqCst);
                let body = format!(r#"{{"choices":[{{"message":{{"content":"{text}"}}}}]}}"#);
                let reply = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(reply.as_bytes());
            }
        });
        (url, hits)
    }

    fn chain_config(classify: &str, backup: &str, memory: Option<&str>) -> Config {
        let memory_tier = memory.map_or(String::new(), |_| {
            r#""memory":{"provider":"mem","model":"m"},"#.to_string()
        });
        let mem_url = memory.unwrap_or("http://unused.invalid");
        let provider =
            |url: &str| format!(r#"{{"kind":"openai","base_url":"{url}","api_key":"k"}}"#);
        let raw = format!(
            r#"{{"telegram_token":"t","allowed_chat_ids":[1],
            "providers":{{"main":{},"bak":{},"mem":{}}},
            "tiers":{{{memory_tier}
              "classify":{{"provider":"main","model":"m"}},
              "classify_backup":{{"provider":"bak","model":"m"}},
              "casual":{{"provider":"main","model":"m"}},"social":{{"provider":"main","model":"m"}},
              "technical":{{"provider":"main","model":"m"}},"research":{{"provider":"main","model":"m"}}}}}}"#,
            provider(classify),
            provider(backup),
            provider(mem_url)
        );
        Config::parse(&raw).unwrap()
    }

    fn ask(cfg: &Config, memory: bool) -> Result<String, String> {
        let msgs = [Msg::new("user", "hi")];
        if memory {
            chat_for_memory(cfg, &msgs, 0)
        } else {
            chat_with_backups(cfg, &msgs, 0)
        }
    }

    #[test]
    fn a_rate_limited_classify_call_falls_back_to_the_backup() {
        let (main, main_hits) = mock_server(vec![(429, "slow down")]);
        let (bak, bak_hits) = mock_server(vec![(200, "from backup")]);
        let cfg = chain_config(&main, &bak, None);
        assert_eq!(ask(&cfg, false).unwrap(), "from backup");
        assert_eq!(
            (
                main_hits.load(Ordering::SeqCst),
                bak_hits.load(Ordering::SeqCst)
            ),
            (1, 1)
        );
    }

    #[test]
    fn when_every_classify_call_fails_the_error_is_returned() {
        let (main, _) = mock_server(vec![(429, "x")]);
        let (bak, _) = mock_server(vec![(500, "y")]);
        let err = ask(&chain_config(&main, &bak, None), false).unwrap_err();
        assert!(err.contains("500"), "last error wins: {err}");
    }

    #[test]
    fn memory_jobs_use_the_memory_tier_first_and_leave_the_classify_chain_alone() {
        let (main, main_hits) = mock_server(vec![(200, "from classify")]);
        let (mem, mem_hits) = mock_server(vec![(200, "from memory")]);
        let cfg = chain_config(&main, &main, Some(&mem));
        assert_eq!(ask(&cfg, true).unwrap(), "from memory");
        assert_eq!(
            (
                main_hits.load(Ordering::SeqCst),
                mem_hits.load(Ordering::SeqCst)
            ),
            (0, 1)
        );
    }

    #[test]
    fn a_failing_memory_tier_falls_back_to_the_classify_chain() {
        let (main, main_hits) = mock_server(vec![(200, "from classify")]);
        let (mem, mem_hits) = mock_server(vec![(500, "down")]);
        let cfg = chain_config(&main, &main, Some(&mem));
        assert_eq!(ask(&cfg, true).unwrap(), "from classify");
        assert_eq!(
            (
                main_hits.load(Ordering::SeqCst),
                mem_hits.load(Ordering::SeqCst)
            ),
            (1, 1)
        );
    }

    #[test]
    fn without_a_memory_tier_memory_jobs_use_the_classify_chain() {
        let (main, _) = mock_server(vec![(200, "from classify")]);
        assert_eq!(
            ask(&chain_config(&main, &main, None), true).unwrap(),
            "from classify"
        );
    }
}
