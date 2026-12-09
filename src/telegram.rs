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

/// How many times one `sendMessage` may be attempted, waiting 1s then 2s between tries. The wait
/// is kept short on purpose: sends happen on the long-poll thread, which cannot fetch new updates
/// while it waits.
const SEND_ATTEMPTS: u32 = 3;

/// Only a connection-level failure is worth repeating. A Telegram status (400 bad markup, 403
/// blocked by the user, 429 rate limit) will not get better by sending the same message again.
fn is_retryable(e: &ureq::Error) -> bool {
    matches!(e, ureq::Error::Transport(_))
}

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
            let chunk_text = chunk.to_string();
            let chunk_html = to_html(&chunk);
            match self.send_with_retry(chat_id, &chunk_html, Some("HTML")) {
                Ok(()) => {}
                Err(e) if matches!(*e, ureq::Error::Status(400, _)) => {
                    if let Err(e) = self.send_with_retry(chat_id, &chunk_text, None) {
                        eprintln!("sendMessage lỗi: {}", self.redact(e));
                    }
                }
                Err(e) => eprintln!("sendMessage lỗi: {}", self.redact(e)),
            }
        }
    }

    /// `send_message` retried up to `SEND_ATTEMPTS` times for connection-level failures, which is
    /// what the router's flaky TLS gives. A message can still be delivered twice when the failure
    /// happens after Telegram accepted it (a timeout while reading the response), since
    /// `sendMessage` has no idempotency key.
    fn send_with_retry(
        &self,
        chat_id: i64,
        text: &str,
        parse_mode: Option<&str>,
    ) -> Result<(), Box<ureq::Error>> {
        let mut attempt = 0;
        loop {
            let e = match self.send_message(chat_id, text, parse_mode) {
                Ok(()) => return Ok(()),
                Err(e) => e,
            };
            attempt += 1;
            if attempt >= SEND_ATTEMPTS || !is_retryable(&e) {
                return Err(e);
            }
            std::thread::sleep(Duration::from_secs(attempt as u64));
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

    fn with_base(base: &str) -> Telegram {
        Telegram {
            base: base.to_string(),
            token: "T".into(),
            agent: ureq::AgentBuilder::new()
                .timeout(Duration::from_secs(5))
                .build(),
        }
    }

    /// Serve on a local port and count requests. `reply` is sent back once the full request has
    /// been read, or the connection is dropped unanswered when it is `None` (what a broken TLS
    /// link looks like to ureq: a Transport error).
    fn serve(reply: Option<&'static str>) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
        use std::sync::atomic::AtomicUsize;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let count = hits.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = match stream {
                    Ok(s) => s,
                    Err(_) => continue,
                };
                count.fetch_add(1, Ordering::SeqCst);
                if let Some(reply) = reply {
                    read_request(&mut stream);
                    let _ = std::io::Write::write_all(&mut stream, reply.as_bytes());
                }
            }
        });
        (base, hits)
    }

    /// Read one HTTP request fully (head, then `Content-Length` bytes) so the reply cannot race
    /// with the client still writing the body.
    fn read_request(stream: &mut std::net::TcpStream) {
        let mut buf: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 512];
        loop {
            let n = match stream.read(&mut chunk) {
                Ok(0) | Err(_) => return,
                Ok(n) => n,
            };
            buf.extend_from_slice(&chunk[..n]);
            let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
                continue;
            };
            let head = String::from_utf8_lossy(&buf[..end]).to_lowercase();
            let body = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if buf.len() >= end + 4 + body {
                return;
            }
        }
    }

    #[test]
    fn a_dropped_connection_is_retried_but_a_status_is_not() {
        let (base, hits) = serve(None);
        with_base(&base).send(1, "xin chào");
        assert_eq!(hits.load(Ordering::SeqCst), SEND_ATTEMPTS as usize);

        // 403 (the user blocked the bot) is final: repeating it cannot help
        let (base, hits) = serve(Some("HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n"));
        with_base(&base).send(1, "xin chào");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn typing_guard_signals_stop_on_drop() {
        let flag = Arc::new(AtomicBool::new(false));
        drop(TypingGuard(flag.clone()));
        assert!(flag.load(Ordering::Relaxed));
    }
}
