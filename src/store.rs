use crate::llm::Msg;
use serde::{Deserialize, Deserializer, Serialize};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub const KEEP_RECENT: usize = 5;
pub const COMPACT_EVERY: usize = 10;

#[derive(Serialize, Deserialize, Clone)]
pub struct Entry {
    pub role: String,
    pub content: String,
    /// Routing tier of the exchange; "" for entries written by older versions.
    #[serde(default)]
    pub tier: String,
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
    Ok(v
        .into_iter()
        .map(|e| match e {
            EntryCompat::New(e) => e,
            EntryCompat::Old(role, content) => Entry { role, content, tier: String::new() },
        })
        .collect())
}

#[derive(Serialize, Deserialize, Default)]
pub struct UserData {
    pub summary: String,
    #[serde(deserialize_with = "de_entries")]
    pub messages: Vec<Entry>,
    pub month: String,
    pub used: u32,
}

impl UserData {
    /// Short-term window: always includes casual messages so follow-ups keep their context.
    pub fn recent(&self) -> Vec<Msg> {
        let start = self.messages.len().saturating_sub(KEEP_RECENT);
        self.messages[start..].iter().map(|e| Msg::new(&e.role, &e.content)).collect()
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

    pub fn push(&mut self, role: &str, content: &str, tier: &str) {
        self.messages.push(Entry { role: role.into(), content: content.into(), tier: tier.into() });
    }

    pub fn needs_compaction(&self) -> bool {
        self.messages.len() >= COMPACT_EVERY
    }

    /// Messages that age out of the recent window and are worth summarizing:
    /// everything except casual exchanges (greetings, thanks, small talk).
    pub fn old_part(&self) -> Vec<Entry> {
        let end = self.messages.len().saturating_sub(KEEP_RECENT);
        self.messages[..end].iter().filter(|e| e.tier != "casual").cloned().collect()
    }

    pub fn apply_compaction(&mut self, new_summary: String) {
        let end = self.messages.len().saturating_sub(KEEP_RECENT);
        self.messages.drain(..end);
        self.summary = new_summary;
    }

    /// Reset the counter on month change; returns current usage.
    pub fn roll_month(&mut self) {
        let m = month_key();
        if self.month != m {
            self.month = m;
            self.used = 0;
        }
    }
}

pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: &str) -> Store {
        Store { dir: PathBuf::from(dir) }
    }

    fn path(&self, chat_id: i64) -> PathBuf {
        self.dir.join(chat_id.to_string()).join("history.json")
    }

    pub fn exists(&self, chat_id: i64) -> bool {
        self.path(chat_id).exists()
    }

    /// Write a raw JSON document (used when restoring from KV); rejects invalid JSON.
    pub fn restore_raw(&self, chat_id: i64, raw: &str) -> Result<(), String> {
        let d: UserData = serde_json::from_str(raw).map_err(|e| format!("JSON từ KV không hợp lệ: {e}"))?;
        self.save(chat_id, &d)
    }

    pub fn load(&self, chat_id: i64) -> UserData {
        std::fs::read_to_string(self.path(chat_id))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// Atomic write (tmp + rename) so a power cut on the router can't corrupt history.
    pub fn save(&self, chat_id: i64, d: &UserData) -> Result<(), String> {
        let p = self.path(chat_id);
        std::fs::create_dir_all(p.parent().unwrap()).map_err(|e| e.to_string())?;
        let tmp = p.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string(d).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &p).map_err(|e| e.to_string())
    }
}

/// "YYYY-MM" in UTC, without pulling in a date crate.
pub fn month_key() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64;
    let z = secs / 86400 + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled() -> UserData {
        let mut d = UserData::default();
        // 12 messages = 6 exchanges; exchanges 1 and 3 are casual
        for i in 0..6 {
            let tier = if i == 1 || i == 3 { "casual" } else { "social" };
            d.push("user", &format!("q{i}"), tier);
            d.push("assistant", &format!("a{i}"), tier);
        }
        d
    }

    #[test]
    fn compaction_skips_casual_but_recent_window_keeps_everything() {
        let d = filled();
        let old: Vec<String> = d.old_part().into_iter().map(|e| e.content).collect();
        // old part = first 7 messages (12 - 5): q0 a0 q1 a1 q2 a2 q3 -> casual q1,a1,q3 dropped
        assert_eq!(old, vec!["q0", "a0", "q2", "a2"]);
        // recent window = last 5 messages, tier irrelevant
        assert_eq!(d.recent().len(), KEEP_RECENT);
    }

    #[test]
    fn apply_compaction_drains_old_messages_including_casual() {
        let mut d = filled();
        d.apply_compaction("S".into());
        assert_eq!(d.messages.len(), KEEP_RECENT);
        assert_eq!(d.summary, "S");
    }

    #[test]
    fn reads_legacy_pair_format() {
        let raw = r#"{"summary":"","messages":[["user","hi"],["assistant","hello"]],"month":"2026-11","used":1}"#;
        let d: UserData = serde_json::from_str(raw).unwrap();
        assert_eq!(d.messages.len(), 2);
        assert_eq!(d.messages[0].content, "hi");
        assert_eq!(d.messages[0].tier, "");
    }

    #[test]
    fn roundtrips_new_format() {
        let mut d = UserData::default();
        d.push("user", "x", "technical");
        let back: UserData = serde_json::from_str(&serde_json::to_string(&d).unwrap()).unwrap();
        assert_eq!(back.messages[0].tier, "technical");
    }
}

#[cfg(test)]
mod last_exchange_tests {
    use super::*;

    #[test]
    fn last_exchange_returns_latest_pair_or_none() {
        let mut d = UserData::default();
        assert!(d.last_exchange().is_none());
        d.push("user", "q1", "technical");
        assert!(d.last_exchange().is_none()); // incomplete pair
        d.push("assistant", "a1", "technical");
        d.push("user", "q2", "casual");
        d.push("assistant", "a2", "casual");
        let (u, a) = d.last_exchange().unwrap();
        assert_eq!((u.content.as_str(), a.content.as_str(), a.tier.as_str()), ("q2", "a2", "casual"));
    }
}
