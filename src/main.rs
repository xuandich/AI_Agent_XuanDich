mod backup;
mod config;
mod kv;
mod llm;
mod router;
mod store;
mod telegram;

use backup::Debouncer;
use config::Config;
use llm::Msg;
use store::{Store, UserData};
use telegram::Telegram;

const SYSTEM_PROMPT: &str = "Bạn là trợ lý AI chạy trên router của người dùng, trả lời ngắn gọn, \
rõ ràng, bằng ngôn ngữ người dùng đang dùng.";

fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| "config.json".into());
    let cfg = match Config::load(&path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Lỗi config: {e}");
            std::process::exit(1);
        }
    };
    let tg = Telegram::new(&cfg.telegram_token);
    let store = Store::new(&cfg.data_dir);
    eprintln!("ai-bot khởi động, {} user trong whitelist", cfg.allowed_chat_ids.len());
    restore_from_kv(&cfg, &store);

    let mut deb = Debouncer::new(std::time::Duration::from_secs(cfg.backup_interval_secs));
    let (fail_tx, fail_rx) = std::sync::mpsc::channel::<i64>();

    let mut offset = 0i64;
    loop {
        // Retry failed uploads, then flush whatever is due (runs at least every ~30s poll).
        while let Ok(id) = fail_rx.try_recv() {
            deb.mark(id);
        }
        flush_backups(&cfg, &store, &mut deb, &fail_tx);

        let updates = match tg.get_updates(offset) {
            Ok(u) => u,
            Err(e) => {
                eprintln!("getUpdates lỗi: {e}");
                std::thread::sleep(std::time::Duration::from_secs(5));
                continue;
            }
        };
        for u in updates {
            offset = u.id + 1;
            if u.chat_id == 0 || u.text.is_empty() {
                continue;
            }
            // Access control: silently ignore anyone not whitelisted
            if !cfg.allowed_chat_ids.contains(&u.chat_id) {
                eprintln!("bỏ qua chat_id không có trong whitelist: {}", u.chat_id);
                continue;
            }
            handle(&cfg, &store, &tg, &mut deb, u.chat_id, &u.text);
        }
    }
}

fn handle(cfg: &Config, store: &Store, tg: &Telegram, deb: &mut Debouncer, chat_id: i64, text: &str) {
    let mut data = store.load(chat_id);
    data.roll_month();

    match text.trim() {
        "/start" => return tg.send(chat_id, "Xin chào! Cứ nhắn tin để trò chuyện. /usage xem quota, /reset xoá lịch sử."),
        "/usage" => {
            return tg.send(chat_id, &format!("Tháng {}: {}/{} câu", data.month, data.used, cfg.monthly_quota));
        }
        "/reset" => {
            let used = data.used;
            let month = data.month.clone();
            data = UserData { used, month, ..Default::default() };
            let _ = store.save(chat_id, &data);
            deb.mark(chat_id);
            return tg.send(chat_id, "Đã xoá lịch sử hội thoại.");
        }
        _ => {}
    }

    if data.used >= cfg.monthly_quota {
        return tg.send(chat_id, "Bạn đã hết quota tháng này.");
    }

    tg.typing(chat_id);
    let prior = data.last_exchange().map(|(u, a)| router::Prior {
        tier: a.tier.clone(),
        user: u.content.clone(),
        assistant: a.content.clone(),
    });
    let tier = router::classify(cfg, text, prior.as_ref());
    let (provider, model) = cfg.resolve(&tier);
    eprintln!("[{chat_id}] tier={tier} model={model}");

    let mut msgs = vec![Msg::new("system", SYSTEM_PROMPT)];
    if !data.summary.is_empty() {
        msgs.push(Msg::new("system", &format!("Tóm tắt hội thoại trước đó: {}", data.summary)));
    }
    msgs.extend(data.recent());
    msgs.push(Msg::new("user", text));

    let max_tokens = if tier == "casual" { 512 } else { 2048 };
    match llm::chat(provider, model, &msgs, max_tokens) {
        Ok(reply) => {
            tg.send(chat_id, &reply);
            data.push("user", text, &tier);
            data.push("assistant", &reply, &tier);
            data.used += 1;
            if data.needs_compaction() {
                compact(cfg, &mut data);
            }
            match store.save(chat_id, &data) {
                // Every saved change (messages, summary, quota counter) is queued for KV;
                // the debouncer rate-limits the actual uploads.
                Ok(()) => deb.mark(chat_id),
                Err(e) => eprintln!("lưu history lỗi: {e}"),
            }
        }
        Err(e) => {
            eprintln!("LLM lỗi: {e}");
            tg.send(chat_id, "Xin lỗi, hiện không gọi được mô hình. Thử lại sau nhé.");
        }
    }
}

fn flush_backups(cfg: &Config, store: &Store, deb: &mut Debouncer, failed: &std::sync::mpsc::Sender<i64>) {
    let Some(kv) = &cfg.kv else { return };
    for id in deb.due(std::time::Instant::now()) {
        match serde_json::to_string(&store.load(id)) {
            Ok(json) => kv::backup_async(kv, id, json, failed.clone()),
            Err(e) => eprintln!("serialize history {id} lỗi: {e}"),
        }
    }
}

/// At startup, fetch history from KV for any whitelisted user whose local file is missing.
/// Right after a router boot the network may not be up yet; starting with empty history
/// would later overwrite the good KV backup, so retry for a few minutes first.
fn restore_from_kv(cfg: &Config, store: &Store) {
    let Some(kv) = &cfg.kv else { return };
    let mut pending: Vec<i64> = cfg.allowed_chat_ids.iter().copied().filter(|&id| !store.exists(id)).collect();
    for attempt in 1..=30 {
        pending.retain(|&id| match kv::get(kv, id) {
            Ok(Some(raw)) => {
                match store.restore_raw(id, &raw) {
                    Ok(()) => eprintln!("đã khôi phục history của {id} từ KV"),
                    Err(e) => eprintln!("khôi phục {id} lỗi (dữ liệu KV hỏng?): {e}"),
                }
                false
            }
            Ok(None) => false, // nothing backed up yet: genuinely a new user
            Err(e) => {
                eprintln!("đọc KV cho {id} lỗi (lần {attempt}/30): {e}");
                true // network/API problem: try again
            }
        });
        if pending.is_empty() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_secs(10));
    }
    eprintln!("CẢNH BÁO: không khôi phục được history của {pending:?} từ KV, tiếp tục với dữ liệu trống");
}

const NO_SUMMARY: &str = "(chưa có)";

const COMPACT_PROMPT: &str = "Bạn duy trì bộ nhớ dài hạn về người dùng cho một trợ lý chat.\n\n\
Tóm tắt hiện tại: {SUMMARY}\n\n\
Hội thoại mới:\n{TRANSCRIPT}\n\
Viết lại bản tóm tắt cập nhật, tối đa 100 từ, dạng gạch đầu dòng ngắn.\n\
Chỉ giữ: sự thật về người dùng (tên, nghề nghiệp, thiết bị, sở thích đã nói rõ), dự án hoặc chủ đề \
họ đang làm, quyết định hoặc kết luận đã chốt, việc còn dang dở.\n\
Bỏ: lời chào, nội dung giải thích chung chung của trợ lý, danh sách khả năng của trợ lý. \
Không suy đoán sở thích hay ý định từ một câu hỏi đơn lẻ.\n\
Giữ nguyên các mục cũ còn đúng. Nếu không có gì đáng nhớ, trả lại nguyên tóm tắt hiện tại \
(hoặc \"(chưa có)\" nếu chưa có gì).\n\
Chỉ trả về bản tóm tắt.";

fn build_compaction_prompt(summary: &str, transcript: &str) -> String {
    let s = if summary.is_empty() { NO_SUMMARY } else { summary };
    COMPACT_PROMPT.replace("{SUMMARY}", s).replace("{TRANSCRIPT}", transcript)
}

/// The model may answer "(chưa có)" when nothing is worth remembering; store that as empty
/// so it is not injected into later prompts as if it were real memory.
fn normalize_summary(s: &str) -> String {
    let t = s.trim();
    if t == NO_SUMMARY {
        String::new()
    } else {
        t.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compaction_prompt_fills_placeholders() {
        let p = build_compaction_prompt("", "user: hi\n");
        assert!(p.contains("Tóm tắt hiện tại: (chưa có)"));
        assert!(p.contains("user: hi"));
        assert!(!p.contains("{SUMMARY}") && !p.contains("{TRANSCRIPT}"));
        let p = build_compaction_prompt("- tên Dịch", "x");
        assert!(p.contains("- tên Dịch"));
    }

    #[test]
    fn placeholder_summary_is_stored_as_empty() {
        assert_eq!(normalize_summary(" (chưa có)\n"), "");
        assert_eq!(normalize_summary(" - tên Dịch\n"), "- tên Dịch");
    }
}

/// Rolling summary: fold old messages into the summary using the free classify-tier model.
fn compact(cfg: &Config, data: &mut UserData) {
    let old = data.old_part();
    if old.is_empty() {
        // Only casual chatter aged out: drop it without an LLM call.
        let keep = data.summary.clone();
        data.apply_compaction(keep);
        return;
    }
    let transcript: String = old.iter().map(|e| format!("{}: {}\n", e.role, e.content)).collect();
    let prompt = build_compaction_prompt(&data.summary, &transcript);
    let (p, model) = cfg.resolve("classify");
    match llm::chat(p, model, &[Msg::new("user", &prompt)], 1024) {
        Ok(s) => data.apply_compaction(normalize_summary(&s)),
        Err(e) => eprintln!("compaction lỗi: {e}"),
    }
}
