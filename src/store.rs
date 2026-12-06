use crate::config::Price;
use crate::llm::Msg;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

/// Messages kept verbatim after a compaction.
pub const KEEP_RECENT: usize = 16;
/// Compaction starts once this many messages are stored.
pub const COMPACT_EVERY: usize = 28;
/// Hard cap: if compaction keeps failing, the oldest messages are dropped instead of growing forever.
pub const MAX_MESSAGES: usize = 60;
pub const MAX_FACTS: usize = 60;
/// Conversation topics kept per user; the least recently used one is dropped past this.
pub const MAX_TOPICS: usize = 16;
const TITLE_CHARS: usize = 60;
/// Longest message kept in history (chars); the full reply is still sent to Telegram.
const STORE_CHARS: usize = 4000;
/// Longest message re-sent to the LLM as conversation context (chars).
const WINDOW_CHARS: usize = 2000;
/// Topics that get a summary hint in the classifier's list, and the hint's length.
const HINTED_TOPICS: usize = 5;
const HINT_CHARS: usize = 100;
/// Stored as the assistant side of an exchange whose LLM call failed.
pub const FAILED_REPLY: &str = "[không trả lời được do lỗi hệ thống]";
/// Title of the topic that legacy (pre-topics) history is moved into.
pub const LEGACY_TOPIC_TITLE: &str = "Hội thoại trước đây";

pub fn truncate_chars(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let t: String = s.chars().take(n).collect();
        format!("{t}…")
    }
}

/// A topic name taken from the message that opened it: its first line, shortened.
pub fn topic_title(first_message: &str) -> String {
    let line = first_message
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("Chủ đề mới");
    truncate_chars(line, TITLE_CHARS)
}

/// Filler words ignored when comparing two topic titles.
const STOPWORDS: &[&str] = &[
    "và", "của", "là", "có", "không", "cho", "mình", "bạn", "với", "để", "được", "này", "đó",
    "cái", "nhé", "thế", "nào", "sao", "làm", "gì", "the", "an", "is", "to", "of", "and", "how",
    "do", "what", "why", "me", "my", "can", "you",
];

fn title_words(s: &str) -> HashSet<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 2 && !STOPWORDS.contains(w))
        .map(str::to_string)
        .collect()
}

/// Two titles are "the same subject" if they share at least two keywords and at least 60% of all
/// their keywords. Stricter than "half": "cài đặt OpenWrt" and "cài đặt Docker" share two of four
/// keywords but are different subjects.
fn titles_similar(a: &str, b: &str) -> bool {
    let (wa, wb) = (title_words(a), title_words(b));
    let shared = wa.intersection(&wb).count();
    let all = wa.union(&wb).count();
    shared >= 2 && shared * 10 >= all * 6
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Topic {
    pub id: u32,
    pub title: String,
    #[serde(default)]
    pub summary: String,
    /// Logical clock value of the last time this topic was used (for least-recently-used eviction).
    #[serde(default)]
    pub last_used: u64,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Entry {
    pub role: String,
    pub content: String,
    /// Routing tier of the exchange; "" for entries written by older versions.
    #[serde(default)]
    pub tier: String,
    /// True for an exchange whose LLM call failed (kept for context, never summarized).
    #[serde(default)]
    pub failed: bool,
    /// Topic id; 0 = none (small talk, or history written before topics existed).
    #[serde(default)]
    pub topic: u32,
}

/// Older versions stored messages as [role, content] pairs; keep reading those.
#[derive(Deserialize)]
#[serde(untagged)]
enum EntryCompat {
    New(Entry),
    Old(String, String),
}

fn de_entries<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Entry>, D::Error> {
    let v: Vec<EntryCompat> = Vec::deserialize(d)?;
    Ok(v.into_iter()
        .map(|e| match e {
            EntryCompat::New(e) => e,
            EntryCompat::Old(role, content) => Entry {
                role,
                content,
                tier: String::new(),
                failed: false,
                topic: 0,
            },
        })
        .collect())
}

/// A question that needs an internet search, waiting for the user to say yes or no.
#[derive(Serialize, Deserialize, Clone)]
pub struct PendingSearch {
    pub text: String,
    pub tier: String,
    pub topic: u32,
    pub wants_code: bool,
}

/// Old messages of one topic that should be folded into that topic's summary.
pub struct CompactionJob {
    pub topic: u32,
    pub entries: Vec<Entry>,
}

/// Tokens one model has billed to one person this month.
#[derive(Serialize, Deserialize, Default, Clone, Copy, Debug, PartialEq)]
pub struct ModelTokens {
    pub input: u64,
    pub output: u64,
}

#[derive(Serialize, Deserialize, Default)]
pub struct UserData {
    /// Legacy single summary from before topics; moved into a topic by `migrate_legacy`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
    /// Durable facts about the user; only ever appended to (or cleared with /forget).
    #[serde(default)]
    pub facts: Vec<String>,
    #[serde(default)]
    pub topics: Vec<Topic>,
    #[serde(default)]
    pub next_topic_id: u32,
    #[serde(default)]
    pub topic_clock: u64,
    #[serde(deserialize_with = "de_entries")]
    pub messages: Vec<Entry>,
    pub month: String,
    pub used: u32,
    /// Replies per tier this month, for /usage.
    #[serde(default)]
    pub tier_counts: BTreeMap<String, u32>,
    /// Searches used this month (each costs a lot of tokens, so they are capped).
    #[serde(default)]
    pub search_used: u32,
    /// Individual searches that really ran this month (a turn can run several); each one is
    /// billed on top of its tokens.
    #[serde(default)]
    pub searches_run: u32,
    /// Tokens billed by the answering model this month (classifier and summaries not counted).
    #[serde(default)]
    pub tokens_in: u64,
    #[serde(default)]
    pub tokens_out: u64,
    /// The same tokens split by the model that answered, for the dollar budget.
    #[serde(default)]
    pub model_tokens: BTreeMap<String, ModelTokens>,
    /// A question that is waiting for the user's yes/no to an internet search.
    #[serde(default)]
    pub pending_search: Option<PendingSearch>,
    /// After a failed compaction: do not try again until this many messages are stored.
    #[serde(default)]
    pub compact_retry_at: usize,
    /// Reply tone the person chose with /style; beats the one in `config.json`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
}

impl UserData {
    // ---------- topics ----------

    pub fn topic(&self, id: u32) -> Option<&Topic> {
        self.topics.iter().find(|t| t.id == id)
    }

    /// (id, title) of every topic, most recently used first: what the classifier gets to choose from.
    pub fn topic_refs(&self) -> Vec<(u32, String)> {
        let mut v: Vec<&Topic> = self.topics.iter().collect();
        v.sort_by_key(|t| std::cmp::Reverse(t.last_used));
        v.into_iter().map(|t| (t.id, t.title.clone())).collect()
    }

    /// Topic list for the classifier: id and title, plus the first line of the summary for the
    /// few most recently used topics, so a message pointing back at an older topic can be found.
    pub fn topic_hints(&self) -> Vec<(u32, String)> {
        self.topic_refs()
            .into_iter()
            .enumerate()
            .map(|(rank, (id, title))| {
                let hint = self
                    .topic(id)
                    .filter(|_| rank < HINTED_TOPICS)
                    .and_then(|t| {
                        t.summary
                            .lines()
                            .map(|l| l.trim_start_matches(['-', ' ']).trim())
                            .find(|l| !l.is_empty())
                    })
                    .map(|l| truncate_chars(l, HINT_CHARS));
                match hint {
                    Some(h) => (id, format!("{title} — {h}")),
                    None => (id, title),
                }
            })
            .collect()
    }

    pub fn touch_topic(&mut self, id: u32) {
        self.topic_clock += 1;
        let clock = self.topic_clock;
        if let Some(t) = self.topics.iter_mut().find(|t| t.id == id) {
            t.last_used = clock;
        }
    }

    /// Topic for a message the classifier says starts a new subject. To keep near-duplicate
    /// topics from piling up, an existing topic with a clearly similar title is reused instead.
    pub fn topic_for_new(&mut self, first_message: &str) -> u32 {
        let title = topic_title(first_message);
        if let Some(id) = self
            .topics
            .iter()
            .find(|t| titles_similar(&t.title, &title))
            .map(|t| t.id)
        {
            self.touch_topic(id);
            return id;
        }
        let id = self.next_topic_id.max(1);
        self.next_topic_id = id + 1;
        self.topic_clock += 1;
        self.topics.push(Topic {
            id,
            title,
            summary: String::new(),
            last_used: self.topic_clock,
        });
        while self.topics.len() > MAX_TOPICS {
            let evict = self
                .topics
                .iter()
                .enumerate()
                .filter(|(_, t)| t.id != id)
                .min_by_key(|(_, t)| t.last_used)
                .map(|(i, _)| i);
            match evict {
                Some(i) => {
                    self.topics.remove(i);
                }
                None => break,
            }
        }
        id
    }

    /// Give a topic a better name (e.g. one written by the model during compaction).
    pub fn rename_topic(&mut self, id: u32, title: &str) {
        let title = title.trim();
        if title.is_empty() {
            return;
        }
        if let Some(t) = self.topics.iter_mut().find(|t| t.id == id) {
            t.title = truncate_chars(title, TITLE_CHARS);
        }
    }

    /// Keep the current summary when the new one is empty ("nothing to add").
    pub fn set_topic_summary(&mut self, id: u32, summary: String) {
        if summary.is_empty() {
            return;
        }
        if let Some(t) = self.topics.iter_mut().find(|t| t.id == id) {
            t.summary = summary;
        }
    }

    /// Forget the whole conversation (messages, topics, summaries); facts and counters stay.
    pub fn reset_conversation(&mut self) {
        self.summary.clear();
        self.topics.clear();
        self.messages.clear();
        self.compact_retry_at = 0;
        self.pending_search = None;
    }

    /// Move pre-topic history (one global summary, untagged messages) into a single topic so
    /// old data keeps working. Safe to call repeatedly.
    pub fn migrate_legacy(&mut self) {
        let has_untagged = self
            .messages
            .iter()
            .any(|e| e.topic == 0 && e.tier != "casual" && !e.failed);
        if !self.topics.is_empty() || (self.summary.is_empty() && !has_untagged) {
            return;
        }
        self.topic_clock += 1;
        let id = self.next_topic_id.max(1);
        self.next_topic_id = id + 1;
        self.topics.push(Topic {
            id,
            title: LEGACY_TOPIC_TITLE.to_string(),
            summary: std::mem::take(&mut self.summary),
            last_used: self.topic_clock,
        });
        for e in self
            .messages
            .iter_mut()
            .filter(|e| e.topic == 0 && e.tier != "casual" && !e.failed)
        {
            e.topic = id;
        }
    }

    // ---------- messages ----------

    /// Short-term context for any message: every stored message in time order, whatever its
    /// topic. The topic label comes from a small model and can be wrong, so keeping the thread
    /// must not depend on it; compaction already keeps the stored history short. Always starts
    /// with a user message; long messages are shortened.
    pub fn context(&self) -> Vec<Msg> {
        self.messages
            .iter()
            .skip_while(|e| e.role != "user")
            .map(|e| Msg::new(&e.role, &truncate_chars(&e.content, WINDOW_CHARS)))
            .collect()
    }

    /// The latest (user, assistant) pair, if the history ends with one.
    pub fn last_exchange(&self) -> Option<(&Entry, &Entry)> {
        let n = self.messages.len();
        if n < 2 {
            return None;
        }
        let (u, a) = (&self.messages[n - 2], &self.messages[n - 1]);
        (u.role == "user" && a.role == "assistant").then_some((u, a))
    }

    pub fn push(&mut self, role: &str, content: &str, tier: &str, topic: u32) {
        self.push_entry(role, content, tier, topic, false);
    }

    /// Record an exchange whose LLM call failed, so "try again" still has something to refer to.
    pub fn push_failed(&mut self, user_text: &str, tier: &str, topic: u32) {
        self.push_entry("user", user_text, tier, topic, true);
        self.push_entry("assistant", FAILED_REPLY, tier, topic, true);
    }

    fn push_entry(&mut self, role: &str, content: &str, tier: &str, topic: u32, failed: bool) {
        self.messages.push(Entry {
            role: role.into(),
            content: truncate_chars(content, STORE_CHARS),
            tier: tier.into(),
            failed,
            topic,
        });
        if self.messages.len() > MAX_MESSAGES {
            let extra = self.messages.len() - MAX_MESSAGES;
            self.messages.drain(..extra);
        }
    }

    pub fn record_reply(&mut self, tier: &str) {
        self.used += 1;
        *self.tier_counts.entry(tier.to_string()).or_insert(0) += 1;
    }

    pub fn add_tokens(&mut self, model: &str, input: u64, output: u64) {
        self.tokens_in += input;
        self.tokens_out += output;
        let m = self.model_tokens.entry(model.to_string()).or_default();
        m.input += input;
        m.output += output;
    }

    /// Estimated dollars this month: each model's tokens times its price in `pricing`
    /// (USD per million tokens). A model missing from the table counts as free.
    pub fn cost_usd(&self, pricing: &HashMap<String, Price>) -> f64 {
        self.model_tokens
            .iter()
            .filter_map(|(m, t)| pricing.get(m).map(|p| p.cost(t.input, t.output)))
            .sum::<f64>()
            + 0.0 // an empty sum is -0.0, which would print as "-0.000"
    }

    /// Estimated dollars including the per-search fee (`search_fee` dollars for each search run).
    pub fn total_cost_usd(&self, pricing: &HashMap<String, Price>, search_fee: f64) -> f64 {
        self.cost_usd(pricing) + f64::from(self.searches_run) * search_fee
    }

    pub fn tokens_total(&self) -> u64 {
        self.tokens_in + self.tokens_out
    }

    // ---------- compaction ----------

    pub fn needs_compaction(&self) -> bool {
        self.messages.len() >= COMPACT_EVERY.max(self.compact_retry_at)
    }

    /// One job per topic that has messages aging out of the recent window. Casual chatter,
    /// failed calls and messages of topics that no longer exist are not summarized.
    pub fn compaction_jobs(&self) -> Vec<CompactionJob> {
        let end = self.messages.len().saturating_sub(KEEP_RECENT);
        let mut jobs: Vec<CompactionJob> = vec![];
        for e in &self.messages[..end] {
            if e.tier == "casual" || e.failed || self.topic(e.topic).is_none() {
                continue;
            }
            match jobs.iter_mut().find(|j| j.topic == e.topic) {
                Some(j) => j.entries.push(e.clone()),
                None => jobs.push(CompactionJob {
                    topic: e.topic,
                    entries: vec![e.clone()],
                }),
            }
        }
        jobs
    }

    /// Drop the aged-out messages. Those of topics in `done` were summarized and are removed; those
    /// of other topics (their summarization failed) stay for the next attempt, nothing is lost.
    /// Casual, failed and orphaned messages are always dropped.
    pub fn finish_compaction(&mut self, done: &HashSet<u32>) {
        let end = self.messages.len().saturating_sub(KEEP_RECENT);
        let known: HashSet<u32> = self.topics.iter().map(|t| t.id).collect();
        let kept: Vec<Entry> = self
            .messages
            .drain(..end)
            .filter(|e| {
                e.tier != "casual"
                    && !e.failed
                    && known.contains(&e.topic)
                    && !done.contains(&e.topic)
            })
            .collect();
        let all_done = kept.is_empty();
        self.messages.splice(0..0, kept);
        self.compact_retry_at = if all_done {
            0
        } else {
            // measured from the current length (it may already be past COMPACT_EVERY), and kept
            // below the hard cap, or the retry could never be reached
            (self.messages.len() + 4).min(MAX_MESSAGES)
        };
    }

    // ---------- facts, counters ----------

    /// Append new facts, skipping duplicates (case-insensitive); the oldest are dropped past the cap.
    pub fn add_facts(&mut self, new: Vec<String>) {
        for f in new {
            let f = f.trim().to_string();
            if f.is_empty() || self.facts.iter().any(|x| x.eq_ignore_ascii_case(&f)) {
                continue;
            }
            self.facts.push(f);
        }
        if self.facts.len() > MAX_FACTS {
            let extra = self.facts.len() - MAX_FACTS;
            self.facts.drain(..extra);
        }
    }

    /// Drop the facts at these zero-based positions; out-of-range and repeated ones are ignored.
    pub fn remove_facts(&mut self, positions: &[usize]) {
        let drop: HashSet<usize> = positions.iter().copied().collect();
        let mut index = 0;
        self.facts.retain(|_| {
            index += 1;
            !drop.contains(&(index - 1))
        });
    }

    /// Reset the monthly counters when the month changes (in the configured timezone).
    pub fn roll_month(&mut self, tz_hours: i32) {
        let m = month_key(tz_hours);
        if self.month != m {
            self.month = m;
            self.used = 0;
            self.search_used = 0;
            self.searches_run = 0;
            self.tokens_in = 0;
            self.tokens_out = 0;
            self.model_tokens.clear();
            self.tier_counts.clear();
        }
    }
}

pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: &str) -> Store {
        Store {
            dir: PathBuf::from(dir),
        }
    }

    fn path(&self, chat_id: i64) -> PathBuf {
        self.dir.join(chat_id.to_string()).join("history.json")
    }

    /// Last confirmed Telegram update offset, so a restart does not replay handled messages.
    pub fn load_offset(&self) -> i64 {
        std::fs::read_to_string(self.dir.join("offset"))
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0)
    }

    pub fn save_offset(&self, offset: i64) {
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(&self.dir)?;
            let tmp = self.dir.join("offset.tmp");
            std::fs::write(&tmp, offset.to_string())?;
            std::fs::rename(&tmp, self.dir.join("offset"))
        };
        if let Err(e) = write() {
            eprintln!("lưu offset lỗi: {e}");
        }
    }

    pub fn exists(&self, chat_id: i64) -> bool {
        self.path(chat_id).exists()
    }

    /// Write a raw JSON document (used when restoring from KV); rejects invalid JSON.
    pub fn restore_raw(&self, chat_id: i64, raw: &str) -> Result<(), String> {
        let mut d: UserData =
            serde_json::from_str(raw).map_err(|e| format!("JSON từ KV không hợp lệ: {e}"))?;
        d.migrate_legacy();
        self.save(chat_id, &d)
    }

    pub fn load(&self, chat_id: i64) -> UserData {
        let mut d: UserData = std::fs::read_to_string(self.path(chat_id))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        d.migrate_legacy();
        d
    }

    /// Atomic write (tmp + rename) so a power cut on the router can't corrupt history.
    pub fn save(&self, chat_id: i64, d: &UserData) -> Result<(), String> {
        let p = self.path(chat_id);
        std::fs::create_dir_all(p.parent().unwrap()).map_err(|e| e.to_string())?;
        let tmp = p.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string(d).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &p).map_err(|e| e.to_string())
    }
}

/// Calendar date (year, month, day) for the given Unix time shifted by `tz_hours`, without
/// pulling in a date crate.
pub fn date_for(unix_secs: i64, tz_hours: i32) -> (i64, u32, u32) {
    let secs = unix_secs + i64::from(tz_hours) * 3600;
    let z = secs.div_euclid(86400) + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64
}

/// "YYYY-MM" for the given Unix time shifted by `tz_hours`.
pub fn month_for(unix_secs: i64, tz_hours: i32) -> String {
    let (y, m, _) = date_for(unix_secs, tz_hours);
    format!("{y:04}-{m:02}")
}

/// Today's date as "D/M/YYYY" in the configured timezone; told to the model, which otherwise
/// has no idea what day it is and treats months-old search results as news from today.
pub fn date_text(tz_hours: i32) -> String {
    let (y, m, d) = date_for(now_secs(), tz_hours);
    format!("{d}/{m}/{y}")
}

pub fn month_key(tz_hours: i32) -> String {
    month_for(now_secs(), tz_hours)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exch(d: &mut UserData, topic: u32, tier: &str, q: &str, a: &str) {
        d.push("user", q, tier, topic);
        d.push("assistant", a, tier, topic);
    }

    /// Two topics (ids returned), `n` exchanges each, interleaved: A B A B ...
    fn two_topics(n: usize) -> (UserData, u32, u32) {
        let mut d = UserData::default();
        let a = d.topic_for_new("cấu hình VLAN trên switch");
        let b = d.topic_for_new("công thức nấu phở bò");
        for i in 0..n {
            exch(
                &mut d,
                a,
                "technical",
                &format!("a-q{i}"),
                &format!("a-a{i}"),
            );
            exch(&mut d, b, "social", &format!("b-q{i}"), &format!("b-a{i}"));
        }
        (d, a, b)
    }

    fn contents(m: &[Msg]) -> Vec<&str> {
        m.iter().map(|m| m.content.as_str()).collect()
    }

    // ----- context -----

    #[test]
    fn context_is_every_stored_message_in_time_order_whatever_the_topic() {
        let (d, _, _) = two_topics(3);
        assert_eq!(
            contents(&d.context()),
            vec![
                "a-q0", "a-a0", "b-q0", "b-a0", "a-q1", "a-a1", "b-q1", "b-a1", "a-q2", "a-a2",
                "b-q2", "b-a2"
            ]
        );
    }

    #[test]
    fn context_of_an_empty_history_is_empty() {
        assert!(UserData::default().context().is_empty());
    }

    #[test]
    fn context_starts_with_user_and_truncates_long_messages() {
        let mut d = UserData::default();
        let t = d.topic_for_new("x");
        d.push("assistant", "stray", "social", t); // an orphaned reply must not lead the context
        d.push("user", &"x".repeat(10_000), "social", t);
        d.push("assistant", &"y".repeat(10_000), "social", t);
        let w = d.context();
        assert_eq!(w.len(), 2);
        assert_eq!(w[0].role, "user");
        assert!(w
            .iter()
            .all(|m| m.content.chars().count() <= WINDOW_CHARS + 1));
    }

    // ----- topics -----

    #[test]
    fn new_topics_get_increasing_ids_and_titles_from_the_first_message() {
        let mut d = UserData::default();
        let a = d.topic_for_new("\n  làm sao đặt IP tĩnh?\nchi tiết thêm");
        let b = d.topic_for_new("hôm nay ăn gì ngon");
        assert_eq!((a, b), (1, 2));
        assert_eq!(d.topic(a).unwrap().title, "làm sao đặt IP tĩnh?");
    }

    #[test]
    fn a_similar_title_reuses_the_existing_topic() {
        let mut d = UserData::default();
        let a = d.topic_for_new("làm sao đặt IP tĩnh cho router OpenWrt?");
        let same = d.topic_for_new("đặt IP tĩnh cho router thế nào?");
        let other = d.topic_for_new("hôm nay ăn gì ngon nhỉ?");
        assert_eq!(same, a);
        assert_ne!(other, a);
        assert_eq!(d.topics.len(), 2);
    }

    #[test]
    fn titles_with_only_filler_words_in_common_are_not_similar() {
        assert!(!titles_similar("làm sao nấu phở?", "làm sao cài OpenWrt?"));
        assert!(!titles_similar("đặt IP tĩnh", "đặt lịch họp")); // one shared word only
                                                                 // two shared words out of four is not enough: different objects of the same verb
        assert!(!titles_similar("cài đặt OpenWrt", "cài đặt Docker"));
        assert!(titles_similar(
            "cài đặt OpenWrt",
            "cài đặt OpenWrt trên router"
        ));
        assert!(titles_similar(
            "cấu hình VLAN trên switch",
            "VLAN switch cấu hình thế nào"
        ));
    }

    #[test]
    fn topics_are_capped_and_the_least_recently_used_is_evicted() {
        let mut d = UserData::default();
        let first = d.topic_for_new("alpha0 beta0 gamma0");
        for i in 1..MAX_TOPICS {
            d.topic_for_new(&format!("alpha{i} beta{i} gamma{i}"));
        }
        assert_eq!(d.topics.len(), MAX_TOPICS);
        d.touch_topic(first); // `first` becomes the most recently used
        let newest = d.topic_for_new("xyz1 qwe2 uvw3");
        assert_eq!(d.topics.len(), MAX_TOPICS);
        assert!(d.topic(first).is_some(), "recently used topic must survive");
        assert!(d.topic(newest).is_some());
        assert!(
            d.topic(2).is_none(),
            "the least recently used topic is evicted"
        );
    }

    #[test]
    fn topic_refs_list_most_recent_first_and_rename_works() {
        let mut d = UserData::default();
        let a = d.topic_for_new("aaa bbb");
        let b = d.topic_for_new("ccc ddd");
        d.touch_topic(a);
        assert_eq!(d.topic_refs()[0].0, a);
        d.rename_topic(b, "  Tên mới  ");
        assert_eq!(d.topic(b).unwrap().title, "Tên mới");
        d.rename_topic(b, "   "); // blank names are ignored
        assert_eq!(d.topic(b).unwrap().title, "Tên mới");
    }

    #[test]
    fn empty_summary_never_overwrites_an_existing_one() {
        let mut d = UserData::default();
        let t = d.topic_for_new("x y");
        d.set_topic_summary(t, "- ý chính".into());
        d.set_topic_summary(t, String::new());
        assert_eq!(d.topic(t).unwrap().summary, "- ý chính");
    }

    #[test]
    fn reset_conversation_keeps_facts_and_counters() {
        let (mut d, _, _) = two_topics(2);
        d.add_facts(vec!["tên Dịch".into()]);
        d.record_reply("social");
        d.reset_conversation();
        assert!(d.topics.is_empty() && d.messages.is_empty());
        assert_eq!((d.facts.len(), d.used), (1, 1));
    }

    // ----- legacy data -----

    #[test]
    fn legacy_summary_and_messages_become_one_topic() {
        let raw = r#"{"summary":"- nhớ cái này","messages":[["user","hi"],["assistant","hello"]],"month":"2026-11","used":1}"#;
        let mut d: UserData = serde_json::from_str(raw).unwrap();
        d.migrate_legacy();
        assert_eq!(d.topics.len(), 1);
        assert_eq!(d.topics[0].title, LEGACY_TOPIC_TITLE);
        assert_eq!(d.topics[0].summary, "- nhớ cái này");
        assert!(d.summary.is_empty());
        assert!(d.messages.iter().all(|e| e.topic == d.topics[0].id));
        // idempotent
        d.migrate_legacy();
        assert_eq!(d.topics.len(), 1);
        // and the legacy field is no longer written out
        let top: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&d).unwrap()).unwrap();
        assert!(
            top.get("summary").is_none(),
            "legacy top-level field is not written out"
        );
    }

    #[test]
    fn casual_only_history_does_not_create_a_topic() {
        let mut d = UserData::default();
        exch(&mut d, 0, "casual", "chào", "chào bạn");
        d.migrate_legacy();
        assert!(d.topics.is_empty());
    }

    #[test]
    fn reads_previous_object_format_without_new_fields() {
        let raw = r#"{"summary":"s","messages":[{"role":"user","content":"x","tier":"social"}],"month":"2026-11","used":1}"#;
        let mut d: UserData = serde_json::from_str(raw).unwrap();
        d.migrate_legacy();
        assert_eq!(d.messages[0].tier, "social");
        assert_eq!(d.topics[0].summary, "s");
        assert_eq!(d.compact_retry_at, 0);
    }

    // ----- compaction -----

    #[test]
    fn jobs_group_old_messages_by_topic_and_skip_casual_failed_and_orphans() {
        let mut d = UserData::default();
        let a = d.topic_for_new("alpha beta");
        let b = d.topic_for_new("gamma delta");
        exch(&mut d, a, "technical", "a1", "a1r");
        exch(&mut d, b, "social", "b1", "b1r");
        exch(&mut d, b, "casual", "cảm ơn", "ok");
        d.push_failed("lỗi", "technical", a);
        exch(&mut d, 77, "social", "mồ côi", "r"); // topic 77 does not exist
        exch(&mut d, a, "technical", "a2", "a2r");
        for i in 0..KEEP_RECENT / 2 {
            exch(&mut d, a, "technical", &format!("recent{i}"), "r");
        }
        let jobs = d.compaction_jobs();
        assert_eq!(jobs.len(), 2);
        let text = |j: &CompactionJob| {
            j.entries
                .iter()
                .map(|e| e.content.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            (jobs[0].topic, text(&jobs[0])),
            (
                a,
                vec!["a1".into(), "a1r".into(), "a2".into(), "a2r".into()]
            )
        );
        assert_eq!(
            (jobs[1].topic, text(&jobs[1])),
            (b, vec!["b1".into(), "b1r".into()])
        );
    }

    #[test]
    fn finish_removes_summarized_topics_but_keeps_failed_ones_for_retry() {
        let (mut d, a, b) = two_topics(8); // 32 messages
        let before = d.messages.len();
        let jobs = d.compaction_jobs();
        assert_eq!(jobs.len(), 2);
        // topic A summarized, topic B failed
        d.finish_compaction(&HashSet::from([a]));
        let old_b = jobs.iter().find(|j| j.topic == b).unwrap().entries.len();
        assert_eq!(d.messages.len(), KEEP_RECENT + old_b);
        assert!(d.messages.len() < before);
        // B's old messages are still at the front, nothing was lost
        assert!(d.messages[..old_b].iter().all(|e| e.topic == b));
        assert!(d.compact_retry_at > 0, "a failure must back off");
    }

    #[test]
    fn finish_with_everything_done_keeps_only_the_recent_window_and_resets_backoff() {
        let (mut d, a, b) = two_topics(8);
        d.compact_retry_at = 8;
        d.finish_compaction(&HashSet::from([a, b]));
        assert_eq!(d.messages.len(), KEEP_RECENT);
        assert_eq!(d.compact_retry_at, 0);
    }

    #[test]
    fn failed_compaction_backs_off_instead_of_retrying_every_message() {
        let (mut d, _, _) = two_topics(COMPACT_EVERY / 4 + 1); // already past the trigger
        let t = d.topics[0].id;
        assert!(d.needs_compaction());
        d.finish_compaction(&HashSet::new()); // everything failed
        assert!(!d.needs_compaction(), "waits for more messages");
        exch(&mut d, t, "technical", "x", "y");
        assert!(!d.needs_compaction(), "one more exchange is still too soon");
        exch(&mut d, t, "technical", "x", "y");
        assert!(d.needs_compaction(), "retried after a few messages");
    }

    #[test]
    fn the_retry_threshold_stays_reachable_below_the_hard_cap() {
        let mut d = UserData::default();
        let t = d.topic_for_new("alpha beta");
        for i in 0..MAX_MESSAGES / 2 {
            exch(&mut d, t, "technical", &format!("q{i}"), "a");
        }
        d.finish_compaction(&HashSet::new());
        assert!(d.compact_retry_at <= MAX_MESSAGES);
    }

    #[test]
    fn hard_cap_drops_oldest_when_compaction_never_succeeds() {
        let mut d = UserData::default();
        let t = d.topic_for_new("x y");
        for i in 0..MAX_MESSAGES {
            exch(&mut d, t, "social", &format!("u{i}"), &format!("a{i}"));
        }
        assert_eq!(d.messages.len(), MAX_MESSAGES);
        assert_eq!(
            d.messages.last().unwrap().content,
            format!("a{}", MAX_MESSAGES - 1)
        );
    }

    #[test]
    fn long_messages_are_truncated_in_storage() {
        let mut d = UserData::default();
        d.push("user", &"x".repeat(10_000), "social", 0);
        assert!(d.messages[0].content.chars().count() <= STORE_CHARS + 1);
    }

    // ----- facts, counters, time, persistence -----

    #[test]
    fn facts_are_appended_deduplicated_and_capped() {
        let mut d = UserData::default();
        d.add_facts(vec![
            "Tên là Dịch".into(),
            " tên là Dịch ".into(),
            "".into(),
        ]);
        assert_eq!(d.facts.len(), 1);
        let n = MAX_FACTS + 10; // more than fit: the oldest go, the newest stay
        d.add_facts((0..n).map(|i| format!("fact {i}")).collect());
        assert_eq!(d.facts.len(), MAX_FACTS);
        assert_eq!(d.facts.last().unwrap(), &format!("fact {}", n - 1));
    }

    #[test]
    fn reply_counts_are_tracked_per_tier_and_reset_each_month() {
        let mut d = UserData::default();
        d.record_reply("social");
        d.record_reply("social");
        d.record_reply("technical");
        assert_eq!(
            (d.used, d.tier_counts["social"], d.tier_counts["technical"]),
            (3, 2, 1)
        );
        d.month = "1999-01".into();
        d.roll_month(0);
        assert_eq!(d.used, 0);
        assert!(d.tier_counts.is_empty());
    }

    #[test]
    fn month_respects_timezone() {
        let t = 1_796_068_800; // 2026-11-30 20:00:00 UTC
        assert_eq!(month_for(t, 0), "2026-11");
        assert_eq!(month_for(t, 7), "2026-12"); // already 03:00 on Dec 1 in UTC+7
        assert_eq!(month_for(0, 0), "1970-01");
        assert_eq!(month_for(951_782_400, 0), "2000-02"); // 2000-02-29 (leap day)
    }

    #[test]
    fn dates_follow_the_timezone() {
        let t = 1_796_068_800; // 2026-11-30 20:00:00 UTC
        assert_eq!(date_for(t, 0), (2026, 11, 30));
        assert_eq!(date_for(t, 7), (2026, 12, 1));
        assert_eq!(date_for(0, 0), (1970, 1, 1));
        assert_eq!(date_for(951_782_400, 0), (2000, 2, 29));
        assert_eq!(date_for(951_782_400 + 86_400, 0), (2000, 3, 1));
        assert_eq!(date_for(-1, 0), (1969, 12, 31));
    }

    #[test]
    fn search_counter_resets_with_the_month_and_pending_clears_on_reset() {
        let mut d = UserData {
            search_used: 4,
            pending_search: Some(PendingSearch {
                text: "giá vàng".into(),
                tier: "social".into(),
                topic: 1,
                wants_code: false,
            }),
            ..Default::default()
        };
        d.reset_conversation();
        assert!(d.pending_search.is_none());
        assert_eq!(d.search_used, 4, "the quota survives /reset");
        d.month = "1999-01".into();
        d.roll_month(0);
        assert_eq!(d.search_used, 0);
    }

    #[test]
    fn searches_add_their_fee_to_the_cost_and_reset_with_the_month() {
        let prices = HashMap::from([(
            "m".to_string(),
            Price {
                input: 1.0,
                output: 5.0,
            },
        )]);
        let mut d = UserData::default();
        d.add_tokens("m", 1_000_000, 0); // $1 of tokens
        d.searches_run = 3;
        assert!((d.total_cost_usd(&prices, 0.01) - 1.03).abs() < 1e-9);
        assert!((d.total_cost_usd(&prices, 0.0) - 1.0).abs() < 1e-9);
        d.reset_conversation();
        assert_eq!(d.searches_run, 3, "the bill survives /reset");
        d.month = "1999-01".into();
        d.roll_month(0);
        assert_eq!(d.searches_run, 0);
    }

    #[test]
    fn roundtrips_topics_and_failed_flags() {
        let mut d = UserData::default();
        let t = d.topic_for_new("alpha beta");
        d.set_topic_summary(t, "- s".into());
        d.push_failed("x", "technical", t);
        d.add_facts(vec!["f".into()]);
        let back: UserData = serde_json::from_str(&serde_json::to_string(&d).unwrap()).unwrap();
        assert!(back.messages[0].failed);
        assert_eq!(
            (back.messages[0].topic, back.messages[0].tier.as_str()),
            (t, "technical")
        );
        assert_eq!(back.topic(t).unwrap().summary, "- s");
        assert_eq!(back.facts, vec!["f"]);
        assert_eq!(back.next_topic_id, d.next_topic_id);
    }

    #[test]
    fn last_exchange_returns_latest_pair_or_none() {
        let mut d = UserData::default();
        assert!(d.last_exchange().is_none());
        d.push("user", "q1", "technical", 1);
        assert!(d.last_exchange().is_none()); // incomplete pair
        d.push("assistant", "a1", "technical", 1);
        d.push("user", "q2", "casual", 0);
        d.push("assistant", "a2", "casual", 0);
        let (u, a) = d.last_exchange().unwrap();
        assert_eq!(
            (u.content.as_str(), a.content.as_str(), a.tier.as_str()),
            ("q2", "a2", "casual")
        );
    }

    #[test]
    fn offset_defaults_to_zero_and_roundtrips() {
        let dir = std::env::temp_dir().join(format!("ai-bot-test-{}", std::process::id()));
        let st = Store::new(dir.to_str().unwrap());
        assert_eq!(st.load_offset(), 0);
        st.save_offset(12345);
        assert_eq!(st.load_offset(), 12345);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn store_migrates_legacy_files_on_load() {
        let dir = std::env::temp_dir().join(format!("ai-bot-test-legacy-{}", std::process::id()));
        let st = Store::new(dir.to_str().unwrap());
        let p = dir.join("7");
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(
            p.join("history.json"),
            r#"{"summary":"- cũ","messages":[["user","hi"],["assistant","hello"]],"month":"2026-11","used":1}"#,
        )
        .unwrap();
        let d = st.load(7);
        assert_eq!(d.topics.len(), 1);
        assert_eq!(d.topics[0].summary, "- cũ");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn topic_hints_add_the_summary_head_to_recent_topics_only() {
        let mut d = UserData::default();
        let ids: Vec<u32> = (0..HINTED_TOPICS + 1)
            .map(|i| d.topic_for_new(&format!("chủ đề{i} alpha{i} beta{i}")))
            .collect();
        for id in &ids {
            d.set_topic_summary(*id, "- Người dùng cài Pale Moon\n- ý hai".into());
            d.touch_topic(*id);
        }
        let hints = d.topic_hints();
        assert_eq!(hints.len(), ids.len());
        assert!(hints[0].1.ends_with("— Người dùng cài Pale Moon"));
        assert!(
            !hints.last().unwrap().1.contains('—'),
            "oldest topic has no hint"
        );
    }

    #[test]
    fn remove_facts_drops_by_position_and_ignores_bad_ones() {
        let mut d = UserData::default();
        d.add_facts((0..6).map(|i| format!("f{i}")).collect());
        d.remove_facts(&[1, 4, 4, 99]);
        assert_eq!(d.facts, vec!["f0", "f2", "f3", "f5"]);
        d.remove_facts(&[]);
        assert_eq!(d.facts.len(), 4);
    }
}
