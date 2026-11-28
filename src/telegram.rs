use serde_json::{json, Value};
use std::time::Duration;

pub struct Update {
    pub id: i64,
    pub chat_id: i64,
    pub text: String,
}

pub struct Telegram {
    base: String,
    agent: ureq::Agent,
}

impl Telegram {
    pub fn new(token: &str) -> Telegram {
        Telegram {
            base: format!("https://api.telegram.org/bot{token}"),
            // long-poll 30s on the server side, so the client timeout must be larger
            agent: ureq::AgentBuilder::new().timeout(Duration::from_secs(45)).build(),
        }
    }

    pub fn get_updates(&self, offset: i64) -> Result<Vec<Update>, String> {
        let v: Value = self
            .agent
            .get(&format!("{}/getUpdates", self.base))
            .query("offset", &offset.to_string())
            .query("timeout", "30")
            .query("allowed_updates", "[\"message\"]")
            .call()
            .map_err(|e| e.to_string())?
            .into_json()
            .map_err(|e| e.to_string())?;
        let mut out = vec![];
        for u in v["result"].as_array().cloned().unwrap_or_default() {
            let id = u["update_id"].as_i64().unwrap_or(0);
            let chat_id = u["message"]["chat"]["id"].as_i64();
            let text = u["message"]["text"].as_str();
            if let (Some(chat_id), Some(text)) = (chat_id, text) {
                out.push(Update { id, chat_id, text: text.to_string() });
            } else {
                // still advance the offset for non-text updates
                out.push(Update { id, chat_id: 0, text: String::new() });
            }
        }
        Ok(out)
    }

    pub fn send(&self, chat_id: i64, text: &str) {
        // Telegram limit is 4096 chars per message
        let chars: Vec<char> = text.chars().collect();
        for chunk in chars.chunks(4000) {
            let s: String = chunk.iter().collect();
            let r = self
                .agent
                .post(&format!("{}/sendMessage", self.base))
                .send_json(json!({"chat_id": chat_id, "text": s}));
            if let Err(e) = r {
                eprintln!("sendMessage lỗi: {e}");
            }
        }
    }

    pub fn typing(&self, chat_id: i64) {
        let _ = self
            .agent
            .post(&format!("{}/sendChatAction", self.base))
            .send_json(json!({"chat_id": chat_id, "action": "typing"}));
    }
}
