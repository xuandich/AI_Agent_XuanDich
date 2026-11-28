//! Cloudflare Workers KV as an off-device backup of per-user history.
//! Local files remain the source of truth; KV is written in the background and
//! only read at startup to restore missing local files (e.g. after sysupgrade).

use crate::config::Kv;
use std::time::Duration;

fn url(kv: &Kv, key: &str) -> String {
    format!(
        "https://api.cloudflare.com/client/v4/accounts/{}/storage/kv/namespaces/{}/values/{}",
        kv.account_id, kv.namespace_id, key
    )
}

fn key_for(chat_id: i64) -> String {
    format!("user_{chat_id}")
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(30))
        .build()
}

pub fn put(kv: &Kv, chat_id: i64, json: &str) -> Result<(), String> {
    agent()
        .put(&url(kv, &key_for(chat_id)))
        .set("Authorization", &format!("Bearer {}", kv.api_token))
        .set("Content-Type", "text/plain")
        .send_string(json)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Ok(None) means the key does not exist yet.
pub fn get(kv: &Kv, chat_id: i64) -> Result<Option<String>, String> {
    match agent()
        .get(&url(kv, &key_for(chat_id)))
        .set("Authorization", &format!("Bearer {}", kv.api_token))
        .call()
    {
        Ok(r) => r.into_string().map(Some).map_err(|e| e.to_string()),
        Err(ureq::Error::Status(404, _)) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// Upload on a separate thread so a slow/failed KV call never delays a Telegram reply.
/// On failure the chat_id is sent back on `failed` so the caller can retry later.
pub fn backup_async(kv: &Kv, chat_id: i64, json: String, failed: std::sync::mpsc::Sender<i64>) {
    let kv = kv.clone();
    std::thread::spawn(move || {
        if let Err(e) = put(&kv, chat_id, &json) {
            eprintln!("KV backup lỗi (chat {chat_id}): {e}");
            let _ = failed.send(chat_id);
        }
    });
}
