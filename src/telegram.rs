use crate::format::{split_chunks, to_html};
use serde_json::{json, Value};
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub struct Update {
    pub id: i64,
    pub chat_id: i64,
    /// The message text, or the caption of a photo.
    pub text: String,
    /// Telegram file id of the biggest usable size of an attached photo.
    pub photo: Option<String>,
}

/// Largest photo size Claude takes comfortably (the API limit is 5 MB per image).
const MAX_PHOTO_BYTES: u64 = 4_000_000;

/// Pick the biggest size of a `photo` array that is not over the byte limit.
fn pick_photo(sizes: &Value) -> Option<String> {
    sizes
        .as_array()?
        .iter()
        .filter(|p| p["file_size"].as_u64().unwrap_or(0) <= MAX_PHOTO_BYTES)
        .max_by_key(|p| p["width"].as_u64().unwrap_or(0) * p["height"].as_u64().unwrap_or(0))
        .and_then(|p| p["file_id"].as_str().map(String::from))
}

#[derive(Clone)]
pub struct Telegram {
    base: String,
    token: String,
    agent: ureq::Agent,
}

impl Telegram {
    pub fn new(token: &str) -> Telegram {
        Telegram {
            base: format!("https://api.telegram.org/bot{token}"),
            token: token.to_string(),
            // long-poll 30s on the server side, so the client timeout must be larger
            agent: ureq::AgentBuilder::new()
                .timeout(Duration::from_secs(45))
                .build(),
        }
    }

    /// Telegram puts the bot token in the URL, and ureq errors include the URL: never log it.
    fn redact(&self, e: impl std::fmt::Display) -> String {
        e.to_string().replace(&self.token, "<TOKEN>")
    }

    pub fn get_updates(&self, offset: i64) -> Result<Vec<Update>, String> {
        let v: Value = self
            .agent
            .get(&format!("{}/getUpdates", self.base))
            .query("offset", &offset.to_string())
            .query("timeout", "30")
            .query("allowed_updates", "[\"message\"]")
            .call()
            .map_err(|e| self.redact(e))?
            .into_json()
            .map_err(|e| self.redact(e))?;
        let mut out = vec![];
        for u in v["result"].as_array().cloned().unwrap_or_default() {
            let id = u["update_id"].as_i64().unwrap_or(0);
            let chat_id = u["message"]["chat"]["id"].as_i64();
            let photo = pick_photo(&u["message"]["photo"]);
            let text = u["message"]["text"]
                .as_str()
                .or_else(|| u["message"]["caption"].as_str())
                .unwrap_or("");
            match chat_id {
                Some(chat_id) if !text.is_empty() || photo.is_some() => out.push(Update {
                    id,
                    chat_id,
                    text: text.to_string(),
                    photo,
                }),
                // still advance the offset for updates the bot cannot use
                _ => out.push(Update {
                    id,
                    chat_id: 0,
                    text: String::new(),
                    photo: None,
                }),
            }
        }
        Ok(out)
    }

    /// Download a photo into memory (JPEG; Telegram re-encodes every `photo`). Nothing is
    /// written to disk.
    pub fn download_photo(&self, file_id: &str) -> Result<Vec<u8>, String> {
        let v: Value = self
            .agent
            .get(&format!("{}/getFile", self.base))
            .query("file_id", file_id)
            .call()
            .map_err(|e| self.redact(e))?
            .into_json()
            .map_err(|e| self.redact(e))?;
        let path = v["result"]["file_path"]
            .as_str()
            .ok_or("Telegram không trả file_path")?;
        let url = format!("https://api.telegram.org/file/bot{}/{path}", self.token);
        let mut bytes = Vec::new();
        self.agent
            .get(&url)
            .call()
            .map_err(|e| self.redact(e))?
            .into_reader()
            .take(MAX_PHOTO_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| self.redact(e))?;
        if bytes.len() as u64 > MAX_PHOTO_BYTES {
            return Err("ảnh quá lớn".into());
        }
        Ok(bytes)
    }

    /// Send a reply: code blocks and bold are rendered via Telegram HTML; if Telegram rejects the
    /// markup (HTTP 400) the same chunk is re-sent as plain text.
    pub fn send(&self, chat_id: i64, text: &str) {
        // Telegram limit is 4096 chars per message; leave headroom
        for chunk in split_chunks(text, 3500) {
            match self.send_message(chat_id, &to_html(&chunk), Some("HTML")) {
                Ok(()) => {}
                Err(e) if matches!(*e, ureq::Error::Status(400, _)) => {
                    if let Err(e) = self.send_message(chat_id, &chunk, None) {
                        eprintln!("sendMessage lỗi: {}", self.redact(e));
                    }
                }
                Err(e) => eprintln!("sendMessage lỗi: {}", self.redact(e)),
            }
        }
    }

    fn send_message(
        &self,
        chat_id: i64,
        text: &str,
        parse_mode: Option<&str>,
    ) -> Result<(), Box<ureq::Error>> {
        let mut body = json!({"chat_id": chat_id, "text": text});
        if let Some(m) = parse_mode {
            body["parse_mode"] = json!(m);
        }
        self.agent
            .post(&format!("{}/sendMessage", self.base))
            .send_json(body)
            .map(|_| ())
            .map_err(Box::new)
    }

    pub fn typing(&self, chat_id: i64) {
        let _ = self
            .agent
            .post(&format!("{}/sendChatAction", self.base))
            .send_json(json!({"chat_id": chat_id, "action": "typing"}));
    }

    /// Keep the "typing…" indicator alive (Telegram clears it after ~5s) until the guard drops.
    pub fn typing_loop(&self, chat_id: i64) -> TypingGuard {
        let stop = Arc::new(AtomicBool::new(false));
        let (tg, flag) = (self.clone(), stop.clone());
        std::thread::spawn(move || {
            while !flag.load(Ordering::Relaxed) {
                tg.typing(chat_id);
                for _ in 0..8 {
                    if flag.load(Ordering::Relaxed) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
            }
        });
        TypingGuard(stop)
    }
}

/// Stops the typing indicator thread when dropped.
pub struct TypingGuard(Arc<AtomicBool>);

impl Drop for TypingGuard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_removes_token_from_error_text() {
        let t = Telegram::new("123456:SECRET-abc");
        let msg = "https://api.telegram.org/bot123456:SECRET-abc/getUpdates: Connection Failed";
        let out = t.redact(msg);
        assert!(!out.contains("SECRET"));
        assert!(out.contains("bot<TOKEN>/getUpdates"));
    }

    #[test]
    fn the_biggest_photo_size_under_the_limit_is_picked() {
        let sizes = json!([
            {"file_id":"s","width":90,"height":60,"file_size":2000},
            {"file_id":"m","width":800,"height":600,"file_size":90000},
            {"file_id":"huge","width":4000,"height":3000,"file_size":9000000},
        ]);
        assert_eq!(pick_photo(&sizes).as_deref(), Some("m"));
        assert_eq!(pick_photo(&json!(null)), None);
        assert_eq!(pick_photo(&json!([])), None);
    }

    #[test]
    fn typing_guard_signals_stop_on_drop() {
        let flag = Arc::new(AtomicBool::new(false));
        drop(TypingGuard(flag.clone()));
        assert!(flag.load(Ordering::Relaxed));
    }
}
