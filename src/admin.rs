//! Tiny LAN-only web page to edit `config.json` without SSH.
//!
//! Hand-rolled on `std::net` (no extra crates). Every request needs HTTP Basic auth with
//! `admin.password`. Secrets are never sent to the browser: they are shown as `MASK`, and a
//! value still equal to `MASK` on save means "keep the old one". A save is validated with
//! `Config::parse` first, the old file is kept as `<path>.bak`, and the new one is written
//! atomically. The bot only reads the config at startup, so a separate "restart" action exits
//! the process (procd respawns it).

use crate::config::Config;
use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

const MASK: &str = "********";
const SECRET_KEYS: [&str; 4] = ["telegram_token", "api_key", "api_token", "password"];
const MAX_BODY: usize = 256 * 1024;
const MAX_REQUEST: u64 = 300 * 1024;
const MAX_CONNECTIONS: usize = 8;
const PAGE: &str = include_str!("admin.html");
const EXAMPLE: &str = include_str!("../config.example.json");
/// How many rotated backups (`<config>.bak1` newest … `.bak5` oldest) are kept.
const BACKUPS: usize = 5;

type WipeFn = Box<dyn Fn(i64, &str) -> Result<(), String> + Send + Sync>;

pub struct Ctx {
    pub path: String,
    pub password: String,
    pub on_restart: Box<dyn Fn() + Send + Sync>,
    /// This month's counters and memory sizes for one chat id (JSON object).
    pub user_stats: Box<dyn Fn(i64) -> Value + Send + Sync>,
    /// Erase stored data of one person: kind is "conversation", "facts" or "all".
    /// Monthly counters are kept, so wiping can never be used to dodge a limit.
    pub wipe_user: WipeFn,
    /// Provider account balance as one line of text (DeepSeek); an error text if unavailable.
    pub balance: Box<dyn Fn() -> Result<String, String> + Send + Sync>,
}

pub struct Resp {
    status: u16,
    ctype: &'static str,
    body: String,
    restart: bool,
}

impl Resp {
    fn new(status: u16, ctype: &'static str, body: impl Into<String>) -> Resp {
        Resp {
            status,
            ctype,
            body: body.into(),
            restart: false,
        }
    }
    fn text(status: u16, body: impl Into<String>) -> Resp {
        Resp::new(status, "text/plain; charset=utf-8", body)
    }
}

/// How often an address that could not be bound yet (e.g. a VPN interface that comes up after
/// the bot) is tried again.
const REBIND_EVERY: Duration = Duration::from_secs(15);

/// What `spawn` did: addresses it listens on now, and ones it keeps retrying in the background.
pub struct Spawned {
    pub bound: Vec<String>,
    pub pending: Vec<String>,
}

/// Start the server on every address in `listen`. A router often has several LAN addresses and
/// one (ZeroTier, VPN) may only appear after boot, so an address that cannot be bound is retried
/// every `REBIND_EVERY` instead of being given up. Errors only if `listen` is empty.
pub fn spawn(listen: &[&str], ctx: Ctx) -> Result<Spawned, String> {
    if listen.is_empty() {
        return Err("không có địa chỉ nào để nghe".to_string());
    }
    let ctx = Arc::new(ctx);
    let active = Arc::new(AtomicUsize::new(0));
    let mut out = Spawned {
        bound: vec![],
        pending: vec![],
    };
    for addr in listen {
        match TcpListener::bind(addr) {
            Ok(l) => {
                warn_if_wildcard(addr);
                out.bound.push(addr.to_string());
                accept_loop(l, ctx.clone(), active.clone());
            }
            Err(e) => {
                eprintln!("trang cấu hình: chưa nghe được {addr} ({e}), sẽ thử lại");
                out.pending.push(addr.to_string());
                let (addr, ctx, active) = (addr.to_string(), ctx.clone(), active.clone());
                std::thread::spawn(move || loop {
                    std::thread::sleep(REBIND_EVERY);
                    if let Ok(l) = TcpListener::bind(&addr) {
                        eprintln!("trang cấu hình: http://{addr}/ (đã nghe được)");
                        warn_if_wildcard(&addr);
                        accept_loop(l, ctx, active);
                        return;
                    }
                });
            }
        }
    }
    Ok(out)
}

fn warn_if_wildcard(addr: &str) {
    if addr.starts_with("0.0.0.0") || addr.starts_with("[::]") {
        eprintln!("CẢNH BÁO: trang admin nghe trên mọi giao diện ({addr}); nên dùng IP LAN");
    }
}

/// Serve connections from `listener` on a new thread.
fn accept_loop(listener: TcpListener, ctx: Arc<Ctx>, active: Arc<AtomicUsize>) {
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            if active.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
                active.fetch_sub(1, Ordering::SeqCst);
                continue; // too many at once: drop
            }
            let (ctx, active) = (ctx.clone(), active.clone());
            std::thread::spawn(move || {
                serve(stream, &ctx);
                active.fetch_sub(1, Ordering::SeqCst);
            });
        }
    });
}

fn serve(stream: TcpStream, ctx: &Ctx) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let resp = match read_request(&stream) {
        Ok((method, path, headers, body)) => route(ctx, &method, &path, &headers, &body),
        Err(r) => r,
    };
    let reason = match resp.status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        413 => "Payload Too Large",
        _ => "Error",
    };
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\n\
         Content-Security-Policy: default-src 'self'; style-src 'unsafe-inline'; \
         script-src 'unsafe-inline'\r\nConnection: close\r\n",
        resp.status,
        reason,
        resp.ctype,
        resp.body.len()
    );
    if resp.status == 401 {
        head.push_str("WWW-Authenticate: Basic realm=\"ai-bot\"\r\n");
    }
    head.push_str("\r\n");
    let mut out = &stream;
    let _ = out.write_all(head.as_bytes());
    let _ = out.write_all(resp.body.as_bytes());
    let _ = out.flush();
    if resp.restart {
        eprintln!("trang admin yêu cầu khởi động lại");
        // Let the browser receive the reply before the process goes away.
        std::thread::sleep(Duration::from_millis(300));
        (ctx.on_restart)();
    }
}

type Request = (String, String, HashMap<String, String>, Vec<u8>);

fn read_request(stream: &TcpStream) -> Result<Request, Resp> {
    let bad = || Resp::text(400, "yêu cầu không hợp lệ");
    let mut r = BufReader::new(stream.take(MAX_REQUEST));
    let mut line = String::new();
    r.read_line(&mut line).map_err(|_| bad())?;
    let mut parts = line.split_whitespace();
    let method = parts.next().ok_or_else(bad)?.to_string();
    let path = parts.next().ok_or_else(bad)?.to_string();
    let mut headers = HashMap::new();
    loop {
        let mut h = String::new();
        let n = r.read_line(&mut h).map_err(|_| bad())?;
        if n == 0 || headers.len() > 64 {
            return Err(bad());
        }
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if len > MAX_BODY {
        return Err(Resp::text(413, "nội dung quá lớn"));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body).map_err(|_| bad())?;
    Ok((method, path, headers, body))
}

/// Pure request handler (no sockets), so it can be unit-tested.
pub fn route(
    ctx: &Ctx,
    method: &str,
    path: &str,
    headers: &HashMap<String, String>,
    body: &[u8],
) -> Resp {
    if !authorized(headers.get("authorization"), &ctx.password) {
        std::thread::sleep(Duration::from_millis(if cfg!(test) { 0 } else { 1000 }));
        return Resp::text(401, "cần đăng nhập");
    }
    // Basic-auth credentials are sent by the browser even for cross-site requests, so every
    // state-changing call must carry a header a foreign page cannot set without CORS.
    let ajax = headers.contains_key("x-requested-with");
    match (method, path) {
        ("GET", "/") => Resp::new(200, "text/html; charset=utf-8", PAGE),
        ("GET", "/api/config") => match read_masked(&ctx.path) {
            Ok(v) => Resp::new(200, "application/json", v),
            Err(e) => Resp::text(400, e),
        },
        ("POST", "/api/config") if ajax => match save(&ctx.path, body) {
            Ok(()) => Resp::text(200, "đã lưu; bấm Khởi động lại để áp dụng"),
            Err(e) => Resp::text(400, e),
        },
        ("GET", "/api/default") => match default_config(&ctx.path) {
            Ok(v) => Resp::new(200, "application/json", v),
            Err(e) => Resp::text(400, e),
        },
        ("GET", "/api/balance") => match (ctx.balance)() {
            Ok(t) => Resp::text(200, t),
            Err(e) => Resp::text(502, e),
        },
        ("GET", "/api/users") => match users_json(ctx) {
            Ok(v) => Resp::new(200, "application/json", v),
            Err(e) => Resp::text(400, e),
        },
        ("POST", "/api/users") if ajax => match save_users(&ctx.path, body) {
            Ok(()) => Resp::text(200, "đã lưu người dùng; bấm Khởi động lại để áp dụng"),
            Err(e) => Resp::text(400, e),
        },
        ("POST", "/api/user-wipe") if ajax => match wipe(ctx, body) {
            Ok(()) => Resp::text(200, "đã xoá"),
            Err(e) => Resp::text(400, e),
        },
        ("GET", "/api/backups") => Resp::new(200, "application/json", list_backups(&ctx.path)),
        ("POST", "/api/backup") if ajax => match make_backup(&ctx.path) {
            Ok(()) => Resp::text(200, "đã tạo backup"),
            Err(e) => Resp::text(400, e),
        },
        ("POST", "/api/restore") if ajax => match restore_backup(&ctx.path, body) {
            Ok(()) => Resp::text(200, "đã khôi phục; bấm Khởi động lại để áp dụng"),
            Err(e) => Resp::text(400, e),
        },
        ("POST", "/api/restart") if ajax => {
            let mut r = Resp::text(200, "đang khởi động lại");
            r.restart = true;
            r
        }
        ("POST", _) => Resp::text(403, "thiếu header X-Requested-With"),
        _ => Resp::text(404, "không có"),
    }
}

fn authorized(header: Option<&String>, password: &str) -> bool {
    let Some(b64) = header.and_then(|h| h.strip_prefix("Basic ")) else {
        return false;
    };
    let Some(raw) = base64_decode(b64.trim()) else {
        return false;
    };
    // "user:password" – the user name is ignored; the password may itself contain ':'
    let Some(i) = raw.iter().position(|&b| b == b':') else {
        return false;
    };
    ct_eq(&raw[i + 1..], password.as_bytes())
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        diff |= (a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0)) as usize;
    }
    diff == 0
}

fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes().take_while(|&c| c != b'=') {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

fn mask(v: &mut Value) {
    match v {
        Value::Object(m) => {
            for (k, x) in m.iter_mut() {
                match x {
                    Value::String(s) if SECRET_KEYS.contains(&k.as_str()) && !s.is_empty() => {
                        *s = MASK.to_string()
                    }
                    _ => mask(x),
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(mask),
        _ => {}
    }
}

/// Put the old secret back wherever the browser sent `MASK` unchanged.
fn unmask(new: &mut Value, old: &Value) {
    if let (Value::Object(n), Value::Object(o)) = (new, old) {
        for (k, nv) in n.iter_mut() {
            let Some(ov) = o.get(k) else { continue };
            match (&nv, ov) {
                (Value::String(s), Value::String(_)) if s == MASK => *nv = ov.clone(),
                _ => unmask(nv, ov),
            }
        }
    }
}

fn contains_mask(v: &Value) -> bool {
    match v {
        Value::String(s) => s == MASK,
        Value::Object(m) => m.values().any(contains_mask),
        Value::Array(a) => a.iter().any(contains_mask),
        _ => false,
    }
}

fn read_masked(path: &str) -> Result<String, String> {
    let raw = std::fs::read_to_string(path).map_err(|e| format!("đọc {path}: {e}"))?;
    let mut v: Value = serde_json::from_str(&raw).map_err(|e| format!("file hiện tại lỗi: {e}"))?;
    mask(&mut v);
    serde_json::to_string(&v).map_err(|e| e.to_string())
}

fn save(path: &str, body: &[u8]) -> Result<(), String> {
    let mut new: Value =
        serde_json::from_slice(body).map_err(|e| format!("JSON không hợp lệ: {e}"))?;
    let old_raw = std::fs::read_to_string(path).map_err(|e| format!("đọc {path}: {e}"))?;
    if let Ok(old) = serde_json::from_str::<Value>(&old_raw) {
        unmask(&mut new, &old);
        // The people list has its own tab and its own save button. A save that does not mention
        // it (the form view) must keep what is on disk, so it can never put back an older copy.
        for key in ["users", "allowed_chat_ids"] {
            if new.get(key).is_none() {
                if let (Some(obj), Some(keep)) = (new.as_object_mut(), old.get(key)) {
                    obj.insert(key.to_string(), keep.clone());
                }
            }
        }
    }
    if contains_mask(&new) {
        return Err(format!(
            "còn giá trị '{MASK}' không khớp khóa cũ nào (đổi tên mục?): hãy nhập lại khóa thật"
        ));
    }
    let text = serde_json::to_string_pretty(&new).map_err(|e| e.to_string())?;
    Config::parse(&text)?; // refuse anything the bot itself would refuse at startup
    install(path, &text)
}

fn read_config(path: &str) -> Result<Config, String> {
    Config::load(path)
}

/// Policies come from the saved file (what will apply after a restart); the counters are live.
fn users_json(ctx: &Ctx) -> Result<String, String> {
    let cfg = read_config(&ctx.path)?;
    let mut rows: Vec<Value> = cfg
        .users
        .iter()
        .map(|u| {
            serde_json::json!({
                "chat_id": u.chat_id, "name": u.name, "enabled": u.enabled,
                "monthly_quota": u.monthly_quota, "search_limit": u.search_limit,
                "monthly_tokens": u.monthly_tokens, "monthly_budget_usd": u.monthly_budget_usd,
                "allow_deep": u.allow_deep, "auto_search": u.auto_search,
                "allow_images": u.allow_images, "style": u.style,
            })
        })
        .collect();
    // people only in `allowed_chat_ids` show up as rows too; saving moves them into `users`
    for id in &cfg.allowed_chat_ids {
        if !cfg.users.iter().any(|u| u.chat_id == *id) {
            rows.push(serde_json::json!({
                "chat_id": id, "name": "", "enabled": true, "monthly_quota": null,
                "search_limit": null, "monthly_tokens": null, "monthly_budget_usd": null,
                "allow_deep": true, "auto_search": false, "allow_images": true, "style": null,
            }));
        }
    }
    for r in rows.iter_mut() {
        let id = r["chat_id"].as_i64().unwrap_or(0);
        r["stats"] = (ctx.user_stats)(id);
    }
    let v = serde_json::json!({
        "defaults": {
            "monthly_quota": cfg.monthly_quota,
            "monthly_budget_usd": cfg.monthly_budget_usd,
            "search_limit": cfg.web_search.as_ref().map(|w| w.monthly_limit),
        },
        "users": rows,
    });
    Ok(v.to_string())
}

/// Replace the whole user list. `allowed_chat_ids` is emptied because every id in it was
/// shown as a row, so a row the user deleted must stay deleted.
fn save_users(path: &str, body: &[u8]) -> Result<(), String> {
    let users: Value =
        serde_json::from_slice(body).map_err(|e| format!("JSON không hợp lệ: {e}"))?;
    if !users.is_array() {
        return Err("cần một danh sách người dùng".into());
    }
    let raw = std::fs::read_to_string(path).map_err(|e| format!("đọc {path}: {e}"))?;
    let mut cfg: Value =
        serde_json::from_str(&raw).map_err(|e| format!("file hiện tại lỗi: {e}"))?;
    let obj = cfg
        .as_object_mut()
        .ok_or("file cấu hình không phải đối tượng")?;
    obj.insert("users".into(), users);
    obj.insert("allowed_chat_ids".into(), Value::Array(vec![]));
    let text = serde_json::to_string_pretty(&cfg).map_err(|e| e.to_string())?;
    Config::parse(&text)?;
    install(path, &text)
}

fn wipe(ctx: &Ctx, body: &[u8]) -> Result<(), String> {
    let v: Value = serde_json::from_slice(body).map_err(|e| format!("JSON không hợp lệ: {e}"))?;
    let id = v["chat_id"].as_i64().ok_or("thiếu chat_id")?;
    let kind = v["kind"].as_str().unwrap_or("");
    if !["conversation", "facts", "all"].contains(&kind) {
        return Err("kind không hợp lệ".into());
    }
    // only people the config knows about: never create data for arbitrary ids
    let cfg = read_config(&ctx.path)?;
    let known = cfg.users.iter().any(|u| u.chat_id == id) || cfg.allowed_chat_ids.contains(&id);
    if !known {
        return Err("chat_id không có trong cấu hình".into());
    }
    (ctx.wipe_user)(id, kind)
}

/// Keep the current file as the newest backup, then atomically put `text` in its place.
fn install(path: &str, text: &str) -> Result<(), String> {
    make_backup(path)?;
    let tmp = format!("{path}.tmp");
    write_private(&tmp, text)?;
    std::fs::rename(&tmp, path).map_err(|e| format!("đổi tên {tmp}: {e}"))
}

fn bak_path(path: &str, n: usize) -> String {
    format!("{path}.bak{n}")
}

/// Shift bak1→bak2 … (the oldest falls off) and copy the current file to bak1.
fn make_backup(path: &str) -> Result<(), String> {
    let cur = std::fs::read_to_string(path).map_err(|e| format!("đọc {path}: {e}"))?;
    for n in (1..BACKUPS).rev() {
        let from = bak_path(path, n);
        if std::path::Path::new(&from).exists() {
            std::fs::rename(&from, bak_path(path, n + 1))
                .map_err(|e| format!("xoay {from}: {e}"))?;
        }
    }
    write_private(&bak_path(path, 1), &cur)
}

fn list_backups(path: &str) -> String {
    let items: Vec<Value> = (1..=BACKUPS)
        .filter_map(|n| {
            let m = std::fs::metadata(bak_path(path, n)).ok()?;
            let t = m
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_secs();
            Some(serde_json::json!({"name": format!("bak{n}"), "time": t, "bytes": m.len()}))
        })
        .collect();
    Value::Array(items).to_string()
}

/// Body is the backup name ("bak1".."bak5"); anything else is refused (no path tricks).
fn restore_backup(path: &str, body: &[u8]) -> Result<(), String> {
    let name = String::from_utf8_lossy(body);
    let n: usize = name
        .trim()
        .strip_prefix("bak")
        .and_then(|d| d.parse().ok())
        .filter(|n| (1..=BACKUPS).contains(n))
        .ok_or("tên backup không hợp lệ")?;
    let text =
        std::fs::read_to_string(bak_path(path, n)).map_err(|e| format!("đọc backup: {e}"))?;
    Config::parse(&text).map_err(|e| format!("backup này không hợp lệ nữa: {e}"))?;
    install(path, &text) // the file being replaced becomes bak1, so a restore can be undone
}

/// Factory defaults for the form: `config.example.json` (placeholders) plus the current
/// `admin` section, so resetting never locks you out of this page. Nothing is written until
/// the user saves.
fn default_config(path: &str) -> Result<String, String> {
    let mut v: Value = serde_json::from_str(EXAMPLE).map_err(|e| e.to_string())?;
    let raw = std::fs::read_to_string(path).map_err(|e| format!("đọc {path}: {e}"))?;
    let cur: Value = serde_json::from_str(&raw).map_err(|e| format!("file hiện tại lỗi: {e}"))?;
    if let (Some(a), Some(o)) = (cur.get("admin"), v.as_object_mut()) {
        o.insert("admin".into(), a.clone());
    }
    mask(&mut v);
    Ok(v.to_string())
}

/// Write a file readable only by the owner (config holds API keys).
fn write_private(path: &str, text: &str) -> Result<(), String> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let err = |e: std::io::Error| format!("ghi {path}: {e}");
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(err)?;
    // `mode` only applies to new files; fix up one that already existed
    f.set_permissions(std::fs::Permissions::from_mode(0o600))
        .map_err(err)?;
    f.write_all(text.as_bytes()).map_err(err)?;
    f.sync_all().map_err(err)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CFG: &str = r#"{"telegram_token":"SECRET-TG","allowed_chat_ids":[1],
        "admin":{"listen":"127.0.0.1:0","password":"hunter2hunter2"},
        "providers":{"cf":{"kind":"openai","base_url":"https://x","api_key":"SECRET-KEY"}},
        "tiers":{"classify":{"provider":"cf","model":"m"},"casual":{"provider":"cf","model":"m"},
        "social":{"provider":"cf","model":"m"},"technical":{"provider":"cf","model":"m"},
        "research":{"provider":"cf","model":"m"}}}"#;

    static WIPED: std::sync::Mutex<Vec<(i64, String)>> = std::sync::Mutex::new(Vec::new());

    fn ctx(name: &str) -> Ctx {
        let path = std::env::temp_dir()
            .join(format!("ai-bot-admin-{}-{name}.json", std::process::id()))
            .to_string_lossy()
            .into_owned();
        std::fs::write(&path, CFG).unwrap();
        Ctx {
            path,
            password: "hunter2hunter2".into(),
            on_restart: Box::new(|| {}),
            balance: Box::new(|| Ok("DeepSeek còn: 1.00 USD".into())),
            user_stats: Box::new(|id| serde_json::json!({"used": id, "tokens_in": 7})),
            wipe_user: Box::new(|id, kind| {
                if id == 666 {
                    Err("boom".into())
                } else {
                    WIPED.lock().unwrap().push((id, kind.to_string()));
                    Ok(())
                }
            }),
        }
    }

    fn hdr(auth: Option<&str>, ajax: bool) -> HashMap<String, String> {
        let mut h = HashMap::new();
        if let Some(pw) = auth {
            // "admin:<pw>" in base64 is built by hand to avoid a test-only encoder
            h.insert(
                "authorization".into(),
                format!("Basic {}", b64(&format!("admin:{pw}"))),
            );
        }
        if ajax {
            h.insert("x-requested-with".into(), "x".into());
        }
        h
    }

    fn b64(s: &str) -> String {
        const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut o = String::new();
        for c in s.as_bytes().chunks(3) {
            let n = (c[0] as u32) << 16
                | (*c.get(1).unwrap_or(&0) as u32) << 8
                | *c.get(2).unwrap_or(&0) as u32;
            for i in 0..4 {
                if i <= c.len() {
                    o.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
                } else {
                    o.push('=');
                }
            }
        }
        o
    }

    #[test]
    fn base64_roundtrip() {
        for s in ["a", "ab", "abc", "admin:p:w d", "tiếng việt"] {
            assert_eq!(base64_decode(&b64(s)).unwrap(), s.as_bytes());
        }
    }

    #[test]
    fn needs_correct_password() {
        let c = ctx("auth");
        assert_eq!(route(&c, "GET", "/", &hdr(None, false), b"").status, 401);
        assert_eq!(
            route(&c, "GET", "/", &hdr(Some("nope"), false), b"").status,
            401
        );
        assert_eq!(
            route(&c, "GET", "/", &hdr(Some("hunter2hunter2"), false), b"").status,
            200
        );
    }

    #[test]
    fn get_hides_secrets() {
        let c = ctx("mask");
        let r = route(
            &c,
            "GET",
            "/api/config",
            &hdr(Some("hunter2hunter2"), false),
            b"",
        );
        assert_eq!(r.status, 200);
        assert!(!r.body.contains("SECRET") && !r.body.contains("hunter2"));
        assert!(r.body.contains(MASK));
    }

    #[test]
    fn save_keeps_masked_secrets_and_makes_backup() {
        let c = ctx("save");
        let h = hdr(Some("hunter2hunter2"), true);
        let got = route(&c, "GET", "/api/config", &h, b"").body;
        let mut v: Value = serde_json::from_str(&got).unwrap();
        v["allowed_chat_ids"] = serde_json::json!([1, 2]);
        let r = route(&c, "POST", "/api/config", &h, v.to_string().as_bytes());
        assert_eq!(r.status, 200, "{}", r.body);
        let saved = std::fs::read_to_string(&c.path).unwrap();
        assert!(saved.contains("SECRET-TG") && saved.contains("SECRET-KEY"));
        assert!(Config::parse(&saved).unwrap().allowed_chat_ids == vec![1, 2]);
        assert!(std::fs::read_to_string(format!("{}.bak1", c.path))
            .unwrap()
            .contains("SECRET-TG"));
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&c.path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn save_can_replace_a_secret() {
        let c = ctx("newkey");
        let h = hdr(Some("hunter2hunter2"), true);
        let mut v: Value =
            serde_json::from_str(&route(&c, "GET", "/api/config", &h, b"").body).unwrap();
        v["telegram_token"] = "NEW-TOKEN".into();
        assert_eq!(
            route(&c, "POST", "/api/config", &h, v.to_string().as_bytes()).status,
            200
        );
        let saved = std::fs::read_to_string(&c.path).unwrap();
        assert!(saved.contains("NEW-TOKEN") && !saved.contains("SECRET-TG"));
    }

    #[test]
    fn invalid_config_is_rejected_and_file_untouched() {
        let c = ctx("bad");
        let h = hdr(Some("hunter2hunter2"), true);
        let r = route(&c, "POST", "/api/config", &h, br#"{"telegram_token":"x"}"#);
        assert_eq!(r.status, 400);
        let r = route(&c, "POST", "/api/config", &h, b"not json");
        assert_eq!(r.status, 400);
        assert_eq!(std::fs::read_to_string(&c.path).unwrap(), CFG);
    }

    #[test]
    fn orphan_mask_is_rejected() {
        let c = ctx("orphan");
        let h = hdr(Some("hunter2hunter2"), true);
        let mut v: Value =
            serde_json::from_str(&route(&c, "GET", "/api/config", &h, b"").body).unwrap();
        // rename the provider: its masked key no longer has an old value to come back to
        let p = v["providers"]["cf"].take();
        v["providers"]["cf2"] = p;
        v["providers"].as_object_mut().unwrap().remove("cf");
        for t in ["classify", "casual", "social", "technical", "research"] {
            v["tiers"][t]["provider"] = "cf2".into();
        }
        let r = route(&c, "POST", "/api/config", &h, v.to_string().as_bytes());
        assert_eq!(r.status, 400);
        assert_eq!(std::fs::read_to_string(&c.path).unwrap(), CFG);
    }

    #[test]
    fn post_needs_ajax_header_and_restart_flag() {
        let c = ctx("csrf");
        let no = hdr(Some("hunter2hunter2"), false);
        assert_eq!(route(&c, "POST", "/api/restart", &no, b"").status, 403);
        assert_eq!(route(&c, "POST", "/api/config", &no, b"{}").status, 403);
        let yes = hdr(Some("hunter2hunter2"), true);
        let r = route(&c, "POST", "/api/restart", &yes, b"");
        assert!(r.status == 200 && r.restart);
    }

    #[test]
    fn backups_rotate_list_and_restore() {
        let c = ctx("bak");
        let h = hdr(Some("hunter2hunter2"), true);
        for _ in 0..7 {
            assert_eq!(route(&c, "POST", "/api/backup", &h, b"").status, 200);
        }
        let list: Value =
            serde_json::from_str(&route(&c, "GET", "/api/backups", &h, b"").body).unwrap();
        assert_eq!(list.as_array().unwrap().len(), BACKUPS); // oldest ones dropped
                                                             // change the live file, then restore bak1 (the original)
        let mut v: Value = serde_json::from_str(CFG).unwrap();
        v["allowed_chat_ids"] = serde_json::json!([9]);
        std::fs::write(&c.path, v.to_string()).unwrap();
        assert_eq!(route(&c, "POST", "/api/restore", &h, b"bak1").status, 200);
        assert_eq!(
            Config::parse(&std::fs::read_to_string(&c.path).unwrap())
                .unwrap()
                .allowed_chat_ids,
            vec![1]
        );
        // the replaced file is now bak1, so the restore itself is undoable
        let b1 = std::fs::read_to_string(format!("{}.bak1", c.path)).unwrap();
        assert!(Config::parse(&b1).unwrap().allowed_chat_ids == vec![9]);
        for bad in ["bak0", "bak6", "../etc/passwd", "bak1/../x", ""] {
            assert_eq!(
                route(&c, "POST", "/api/restore", &h, bad.as_bytes()).status,
                400,
                "{bad}"
            );
        }
    }

    #[test]
    fn default_keeps_admin_and_hides_secrets() {
        let c = ctx("default");
        let h = hdr(Some("hunter2hunter2"), false);
        let r = route(&c, "GET", "/api/default", &h, b"");
        assert_eq!(r.status, 200);
        let v: Value = serde_json::from_str(&r.body).unwrap();
        assert_eq!(v["admin"]["listen"], "127.0.0.1:0");
        assert!(!r.body.contains("hunter2") && !r.body.contains("SECRET"));
        assert!(v["tiers"]["research"].is_object());
    }

    #[test]
    fn users_list_merges_legacy_ids_and_live_stats() {
        let c = ctx("users");
        let h = hdr(Some("hunter2hunter2"), true);
        let v: Value = serde_json::from_str(&route(&c, "GET", "/api/users", &h, b"").body).unwrap();
        assert_eq!(v["defaults"]["monthly_quota"], 500);
        let u = &v["users"][0]; // CFG whitelists chat id 1 via allowed_chat_ids
        assert_eq!(
            (u["chat_id"].as_i64(), u["enabled"].as_bool()),
            (Some(1), Some(true))
        );
        assert_eq!(u["stats"]["tokens_in"], 7);
    }

    #[test]
    fn saving_users_replaces_the_list_and_clears_legacy_ids() {
        let c = ctx("saveusers");
        let h = hdr(Some("hunter2hunter2"), true);
        let body = r#"[{"chat_id":10,"name":"An","enabled":true,"monthly_quota":20,
            "search_limit":null,"monthly_tokens":9000,"allow_deep":false,"auto_search":true},
            {"chat_id":11,"name":"Bình","enabled":false}]"#;
        let r = route(&c, "POST", "/api/users", &h, body.as_bytes());
        assert_eq!(r.status, 200, "{}", r.body);
        let cfg = Config::parse(&std::fs::read_to_string(&c.path).unwrap()).unwrap();
        assert!(cfg.allowed_chat_ids.is_empty());
        assert_eq!(cfg.allowed_ids(), vec![10]);
        let p = cfg.policy(10).unwrap();
        assert_eq!(
            (p.quota, p.monthly_tokens, p.allow_deep, p.auto_search),
            (20, Some(9000), false, true)
        );
        assert!(cfg.policy(11).is_none() && cfg.policy(1).is_none());
        // secrets untouched by a users-only save
        assert!(std::fs::read_to_string(&c.path)
            .unwrap()
            .contains("SECRET-TG"));
    }

    #[test]
    fn saving_users_rejects_bad_input_and_keeps_the_file() {
        let c = ctx("badusers");
        let h = hdr(Some("hunter2hunter2"), true);
        for body in [
            "[]",                                 // nobody allowed
            r#"[{"chat_id":1,"enabled":false}]"#, // nobody enabled
            r#"[{"chat_id":1},{"chat_id":1}]"#,   // duplicate
            r#"[{"chat_id":"x"}]"#,               // wrong type
            r#"{"chat_id":1}"#,                   // not a list
            "nope",
        ] {
            assert_eq!(
                route(&c, "POST", "/api/users", &h, body.as_bytes()).status,
                400,
                "{body}"
            );
        }
        assert_eq!(std::fs::read_to_string(&c.path).unwrap(), CFG);
    }

    #[test]
    fn wipe_only_known_users_and_valid_kinds() {
        let c = ctx("wipe");
        let h = hdr(Some("hunter2hunter2"), true);
        let ok = route(
            &c,
            "POST",
            "/api/user-wipe",
            &h,
            br#"{"chat_id":1,"kind":"facts"}"#,
        );
        assert_eq!(ok.status, 200);
        assert!(WIPED.lock().unwrap().contains(&(1, "facts".to_string())));
        for body in [
            r#"{"chat_id":2,"kind":"all"}"#,    // not in config
            r#"{"chat_id":1,"kind":"rm -rf"}"#, // bad kind
            r#"{"kind":"all"}"#,                // no id
        ] {
            assert_eq!(
                route(&c, "POST", "/api/user-wipe", &h, body.as_bytes()).status,
                400,
                "{body}"
            );
        }
        let no_ajax = hdr(Some("hunter2hunter2"), false);
        assert_eq!(
            route(
                &c,
                "POST",
                "/api/user-wipe",
                &no_ajax,
                br#"{"chat_id":1,"kind":"all"}"#
            )
            .status,
            403
        );
    }

    #[test]
    fn balance_is_for_the_logged_in_admin_only() {
        let c = ctx("balance");
        let no = hdr(None, false);
        assert_eq!(route(&c, "GET", "/api/balance", &no, b"").status, 401);
        let h = hdr(Some("hunter2hunter2"), false);
        let r = route(&c, "GET", "/api/balance", &h, b"");
        assert_eq!((r.status, r.body.as_str()), (200, "DeepSeek còn: 1.00 USD"));
    }

    #[test]
    fn spawn_binds_what_it_can_and_keeps_retrying_the_rest() {
        // port 0 = any free port; 192.0.2.123 is not an address of this machine
        let r = spawn(&["127.0.0.1:0", "192.0.2.123:1"], ctx("spawn1")).unwrap();
        assert_eq!(r.bound, vec!["127.0.0.1:0".to_string()]);
        assert_eq!(r.pending, vec!["192.0.2.123:1".to_string()]);
        let none = spawn(&["192.0.2.123:1"], ctx("spawn2")).unwrap();
        assert!(none.bound.is_empty() && none.pending.len() == 1);
        assert!(spawn(&[], ctx("spawn3")).is_err());
    }

    #[test]
    fn saving_the_form_never_puts_back_an_older_people_list() {
        let c = ctx("keepusers");
        let h = hdr(Some("hunter2hunter2"), true);
        // 1. the people tab saves a new list
        let users = r#"[{"chat_id":10,"name":"An","monthly_quota":0}]"#;
        assert_eq!(
            route(&c, "POST", "/api/users", &h, users.as_bytes()).status,
            200
        );
        // 2. the form (loaded earlier) saves the rest of the config without a `users` key
        let mut cfg: serde_json::Value =
            serde_json::from_str(&route(&c, "GET", "/api/config", &h, b"").body).unwrap();
        cfg.as_object_mut().unwrap().remove("users");
        cfg.as_object_mut().unwrap().remove("allowed_chat_ids");
        cfg["monthly_quota"] = serde_json::json!(123);
        let r = route(&c, "POST", "/api/config", &h, cfg.to_string().as_bytes());
        assert_eq!(r.status, 200, "{}", r.body);
        let saved = Config::parse(&std::fs::read_to_string(&c.path).unwrap()).unwrap();
        assert_eq!(saved.monthly_quota, 123, "the form change is saved");
        assert_eq!(
            saved.allowed_ids(),
            vec![10],
            "the people list is untouched"
        );
        assert_eq!(saved.users[0].monthly_quota, Some(0));
        // the raw JSON view may still change the list on purpose
        cfg["users"] = serde_json::json!([{"chat_id":11,"name":"Bình"}]);
        let r = route(&c, "POST", "/api/config", &h, cfg.to_string().as_bytes());
        assert_eq!(r.status, 200, "{}", r.body);
        let saved = Config::parse(&std::fs::read_to_string(&c.path).unwrap()).unwrap();
        assert_eq!(saved.users[0].chat_id, 11);
    }
}
