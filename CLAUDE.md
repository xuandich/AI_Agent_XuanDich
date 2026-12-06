# AI_Agent — ghi chú dự án

Bot chat AI viết bằng Rust, chạy trên router Linksys WRT1200AC (OpenWrt, ARMv7), điều khiển qua Telegram. Chỉ gọi API LLM bên ngoài, không chạy model trên máy. README.md mô tả cho người dùng; file này là ghi chú cho người và Claude làm tiếp dự án.

## Quy ước làm việc với chủ dự án
- Trả lời bằng tiếng Việt.
- Commit message **rất ngắn**, **không co-author** (không thêm dòng `Co-Authored-By`). Chỉ commit khi được bảo; push chỉ khi được bảo "push".
- Không bao giờ đưa khóa/token vào commit, log hay câu trả lời. `config.json` chứa khóa thật, bị `.gitignore`, chmod 600. Chỉ `config.example.json` (placeholder) được commit. Quét khóa trước mỗi commit.
- Chỉ deploy khi chủ dự án bảo. Khi đã bảo "deploy" thì làm luôn (commit rồi deploy), không hỏi lại IP hay xin xác nhận. Giữ chốt an toàn của `deploy.sh`: không tự dùng `FORCE=1` khi config router đã bị sửa khác lần trước, mà báo lại.
- Router có 2 IP: LAN `192.168.2.1`, ZeroTier `192.168.191.2` (trang admin cổng 8088 nghe cả hai). Deploy: luôn ping cả 2 IP cùng lúc (`ping -c1 -W3`), IP nào trả lời trước thì dùng IP đó cho `deploy/deploy.sh root@<IP>`; không thử LAN trước rồi mới chờ timeout sang ZeroTier.
- Config thật (dev và router, tính đến 2026-12-02): Claude **đang bật** và trả lời cho mọi tier (`casual`, `social`, `technical` → `claude-haiku-5-5`, `research` → `claude-sonnet-5-5`, effort medium). Phân loại chạy Groq, backup Cloudflare rồi Claude. DeepSeek và Cloudflare vẫn khai báo trong providers nhưng không tier trả lời nào dùng. `config.example.json` vẫn là cấu hình mẫu cũ (DeepSeek + Cloudflare, Claude tắt), nên không phản ánh máy thật.
- Báo cáo trung thực: cái gì đã kiểm chứng, cái gì chưa (ví dụ chưa thử trên router thật, chưa thử CI trên GitHub).

## Quy tắc viết code
Chung:
- Đọc hết file này trước khi viết code. Không tự ý đổi cấu trúc thư mục hiện có; chỉ sửa đúng những file liên quan đến việc được giao.
- Nếu thay đổi lớn hơn vài file hoặc phải thêm thư viện mới, hỏi lại trước khi làm.
- Không để code bị comment out, không để TODO trong code đã giao. Mỗi hàm làm một việc, dài không quá khoảng 40 dòng.
- Liệt kê các việc cần làm trước khi tiến hành.

Rust:
- Code định dạng bằng `cargo fmt`, không có cảnh báo từ `cargo clippy -- -D warnings`.
- Trong code thư viện, không dùng `unwrap()` hay `expect()` để xử lý lỗi thường gặp; trả về `Result` với kiểu lỗi rõ ràng.
- Kiểu dùng CamelCase, hàm và biến dùng snake_case, tuân theo Rust API Guidelines.
- Sau mỗi lần sửa, chạy `cargo fmt`, `cargo clippy` và `cargo test`.

Báo kết quả:
- Nói rõ đã chạy những lệnh nào và kết quả ra sao. Lệnh nào không chạy được thì nói thẳng, không ghi là đã kiểm tra.

## Phần cứng và ràng buộc
- Flash trống chỉ ~15 MB, RAM trống ~400 MB. Dữ liệu chạy trong RAM (`/tmp/ai-bot` là tmpfs, đã kiểm trên router), mất khi reboot, nên có sao lưu lên Cloudflare KV.
- **Quy tắc:** dữ liệu bộ nhớ (lịch sử, facts, tóm tắt) chỉ nằm trong RAM, không bao giờ ghi ra flash của router. Tính năng mới không được thêm file cache hay backup của bộ nhớ ra đĩa; nơi sao lưu duy nhất là Cloudflare KV. Config và binary nằm trên flash vì không phải dữ liệu bộ nhớ. Trên Ubuntu dev `data_dir` là thư mục thường, chỉ để test.
- Binary release ~1.5 MB (opt-level z, LTO, panic=abort, strip).
- Không dùng tokio. HTTP đồng bộ bằng `ureq` (rustls/ring), `serde`, `serde_json`, `signal-hook`.

## Kiến trúc
- Telegram long-poll, whitelist `allowed_chat_ids`, mỗi người một worker thread (tin của một người xử lý theo thứ tự). Offset lưu ra file (giao tối đa một lần).
- Mỗi câu hỏi qua **một lượt phân loại** (Groq, miễn phí) trả 4 từ: `LABEL TOPIC CODE SEARCH`, ví dụ `technical 3 nocode nosearch`. Rồi chọn model theo tier trong `config.json`:
  - `classify` → Groq `openai/gpt-oss-20b`; lỗi thì thử lần lượt `classify_backup` (Cloudflare), `classify_backup2` (Claude Haiku, effort low), cuối cùng rơi về `social`. Groq free chỉ 8000 token/phút cho cả tổ chức (~10 lượt phân loại/phút) nên có thể 429, khi đó sang backup.
  - Thực tế đang chạy: `casual`, `social`, `technical` → Claude `claude-haiku-5-5` (effort medium); `research` → Claude `claude-sonnet-5-5` (effort medium, 8192 token).
  - Nén bộ nhớ và dọn facts dùng tier tùy chọn `memory` (thực tế: Claude `claude-haiku-5-5`, effort low, 4096 token); thiếu, tắt hoặc lỗi thì rơi về chuỗi classify (`router::chat_for_memory`). Nén chạy sau khi đã trả lời nhưng giữ khóa của người dùng đó, nên tin kế tiếp của họ phải chờ nén xong.
  - Cấu hình mẫu / thiết kế ban đầu (để tiết kiệm): `casual` → Cloudflare `@cf/openai/gpt-oss-20b`, `social`/`technical` → DeepSeek `deepseek-chat`, `research` → DeepSeek `deepseek-reasoner`. Muốn quay lại thì đổi `tiers` trong `config.json`.
  - Provider tắt thì tier rơi về `social`. `fallback_tier` (mặc định `casual`) để thử lại khi provider lỗi.
- `casual` gồm chào hỏi, cảm ơn, xã giao ngắn và câu hỏi về chính bot. `casual` không tạo chủ đề và không bị tóm tắt.
- **Quy tắc code:** không gửi code trừ khi người dùng yêu cầu rõ (tiết kiệm token). Ba lớp: nhãn `code/nocode` của bộ phân loại, câu lệnh hệ thống `NO_CODE_RULE/CODE_RULE`, và `strip_code_blocks` làm lưới an toàn.
- **Tìm kiếm internet:** `web_search.provider` là DeepSeek (công cụ `deepseek_web_search`, model `deepseek-flash`, tắt thinking) hoặc Claude (công cụ `web_search_20250305` của Anthropic, model ví dụ `claude-haiku-5-5`, tối đa 2 lượt mỗi câu; đã thử Haiku 5.5 chạy được). Mỗi câu tìm tốn khoảng 8–17k token; phí riêng của công cụ tìm kiếm Anthropic là 10 $ cho 1000 lần tìm (0,01 $ mỗi lần, theo trang giá chính thức, tra 2026-12-06), tính thêm vào token, và bot đã cộng vào chi phí ước tính: `web_search.usd_per_search` (mặc định 0,01 với provider kiểu `anthropic`, 0 với provider khác), `UserData.searches_run` đếm từng lần tìm thật trong tháng (khác `search_used` đếm lượt có tìm; một lượt Claude hay tìm đủ 2 lần), `UserData::total_cost_usd`. Mặc định **hỏi người dùng trước** ("có/không"), trừ lệnh `/search` và người có `users[].auto_search=true`: người này không bị hỏi, và mọi câu trả lời (trừ tier `casual` và `research`) đều được gắn công cụ tìm, để chính model quyết định có tìm hay không, không qua cổng của bộ phân loại (`offers_search_tool`, `under_search_cap` trong `main.rs`); tier `research` giữ cổng cũ để vẫn chạy bằng model của tier. Đường tìm dùng `web_search.model`, không theo tier. Trần `search_limit`/`monthly_limit` vẫn áp dụng. Token của lượt tìm đã được tính (usage API gồm cả kết quả tìm: đo 1 lượt tìm với prompt ~40 token báo vào ~15,8k), phí riêng mỗi lần tìm của Anthropic được cộng vào chi phí ước tính. Trần `web_search.monthly_limit` (mặc định 30/tháng/người), chỉ tính lượt thật sự chạy. Mọi prompt có "Hôm nay là ngày …", nếu không kết quả tìm bị cũ.
- **Mỗi câu trả lời kèm dòng cuối** (sau đường kẻ `=====`): model đã trả lời và số token vào/ra. Dòng này không lưu vào lịch sử. Không gồm token của lượt phân loại và tóm tắt.
- `/usage` hiện quota tháng, số tìm kiếm, và neuron Cloudflare dùng hôm nay (đọc qua GraphQL `aiInferenceAdaptiveGroups`, hạn mức miễn phí 10.000 neuron/ngày, reset 0h UTC; token cần quyền Account Analytics: Read).

## Người dùng và trang cấu hình
- **Ảnh:** người dùng gửi ảnh (có thể kèm caption) thì `telegram.rs` chọn cỡ ảnh lớn nhất ≤ 4 MB, `download_photo` tải vào RAM (không ghi đĩa), `llm::Image` mã base64 và gửi Claude dưới dạng khối `image` (`anthropic_content`); provider kiểu `openai` không xem được ảnh nên chỉ nhận một ghi chú chữ. Lịch sử chỉ lưu chữ `[ảnh] <câu hỏi>`, ảnh bỏ sau lượt đó. Tin có ảnh không đi qua cổng tìm kiếm. Bật cho mọi người; `users[].allow_images=false` (ô "Cho gửi ảnh" trên trang admin) thì bot từ chối. Chỉ nhận ảnh dạng `photo` (không nhận file ảnh gửi dạng tài liệu). Token ảnh nằm trong `usage` của API nên đã vào bộ đếm.
- Whitelist = `users` (enabled) ∪ `allowed_chat_ids`; `users` thắng khi trùng id. Mỗi người có thể có `monthly_quota`, `search_limit`, `monthly_tokens` (bỏ trống = mặc định chung; 0 = không giới hạn; số khác = giới hạn đó. `monthly_quota` và `web_search.monthly_limit` chung cũng vậy), `monthly_tokens`, `allow_deep` (`Config::policy`). `allow_deep=false` chặn `/deep` và hạ tier `research` xuống `technical`.
- **Giọng trả lời:** `users[].style` = `doi_thuong` (mặc định) / `tinh_cam` / `hai_huoc`, chọn trên trang admin. Xưng "tôi - bạn". Prompt gồm `TONE_BASE` + `style_rule` (`tone_prompt` trong `main.rs`); riêng tier `casual` có thêm ví dụ mẫu (`style_examples`) vì model nhỏ bám ví dụ tốt hơn quy tắc. `Config::parse` từ chối giá trị lạ. Người dùng tự đổi bằng `/style` (lưu ở `UserData.style`, thắng config, có hiệu lực ngay, `config::parse_style` nhận cả tên tiếng Việt); config chỉ là giá trị mặc định. Đã thử: đời thường và tình cảm rõ, hài hước còn nhạt (tier `social` gần như không đùa).
- Token đếm trong `UserData` (`tokens_in/out`, reset cùng tháng), chỉ tính model trả lời; không tính phân loại/tóm tắt.
- Trang admin (`src/admin.rs` + `admin.html`, `std::net`, không thêm crate): bind IP LAN, HTTP Basic với `admin.password`, khóa hiện `********` và được ghép lại khi lưu, `Config::parse` kiểm tra trước khi ghi, ghi atomic chmod 600, 5 bản `config.json.bak1..5` xoay vòng, POST đòi header `X-Requested-With`. Config chỉ đọc lúc khởi động nên có nút Khởi động lại (thoát sạch, procd respawn).
- Xoá dữ liệu người dùng từ trang admin qua `wipe_user`: giữ bộ đếm tháng, lấy `user_lock` (mỗi người một khóa, `handle` cũng giữ) và đẩy KV sau khi xoá.
- `admin.listen` là một chuỗi `IP:cổng` hoặc một danh sách (nhiều địa chỉ LAN của router; địa chỉ chưa bind được, ví dụ giao diện ZeroTier lên sau bot, được thử lại mỗi 15 giây). Trên Ubuntu phải là `127.0.0.1:…` (IP của router không bind được). `config.json.*` nằm trong `.gitignore` vì backup chứa khóa.

## Bộ nhớ (src/store.rs)
- Tách theo **chủ đề**: tối đa 16 chủ đề (LRU), mỗi chủ đề có tiêu đề và bản tóm tắt ~300 từ. Tối đa 60 tin (mỗi tin ≤ 4000 ký tự), 60 "facts" về người dùng. Ngữ cảnh ngắn hạn là **toàn bộ tin đang lưu** theo thời gian, không lọc theo chủ đề (`UserData::context`), vì nhãn chủ đề do model nhỏ đoán và có thể sai; nén bộ nhớ giữ số tin này trong khoảng 16–28. Nhãn chủ đề chỉ dùng để chọn bản tóm tắt dài hạn và xếp tóm tắt khi nén. Đo trên router (2026-12-04): trung bình ~350 ký tự mỗi tin; 3 lượt đầu sau khi đổi tốn trung bình ~6,6k token vào mỗi lượt (gồm cả facts và tóm tắt), theo bộ đếm `tokens_in`. Phần tăng so với trước chưa tách được. Theo giá trong config (Haiku 0,1 $/triệu token vào) thì chưa đáng kể.
- Chống chủ đề trùng: bộ phân loại thấy danh sách chủ đề hiện có (kèm dòng đầu bản tóm tắt của 5 chủ đề gần dùng nhất, `topic_hints`); `titles_similar` (≥2 từ khoá chung và ≥60%) gộp tiêu đề na ná.
- Dọn facts (`cleanup_facts_with`): trước mỗi lần nén, nếu có ≥30 facts, model chỉ ra số thứ tự các mục cần bỏ (trùng, mâu thuẫn, không phải về người dùng, số đo nhất thời); mục không được nêu thì giữ nguyên, đề nghị bỏ >70% thì bỏ qua. Làm trước khi nén vì `add_facts` đẩy mục cũ nhất ra khi đầy 60, trong khi rác còn lại.
- Nén bộ nhớ khi có 28 tin: giữ 16 tin gần nhất, mỗi chủ đề một lượt gọi LLM. Chủ đề lỗi giữ nguyên tin và lùi lại bằng `compact_retry_at`. Lệnh lỗi được đánh dấu `failed`, không bao giờ đem đi tóm tắt.
- Sao lưu: file JSON cục bộ + Cloudflare KV key `user_<chat_id>`, gom lại (`backup_interval_secs`=60), đẩy ngay khi nhận SIGTERM (`term_timeout 15` trong procd). **Quy tắc đồng bộ:** chưa đọc được KV thì không bao giờ ghi lên KV (`SyncGate` trong `backup.rs`). Khởi động: người có file local được coi là đã đồng bộ; người chưa có file thì khôi phục từ KV (thử 6 lần × 10 giây). Người nào vẫn chưa đọc được KV thì bị chặn: không đẩy KV (kể cả khi tắt), không xử lý tin (trả "bộ nhớ đang đồng bộ"), không cho xoá từ trang admin, và được thử lại ở tin nhắn kế tiếp. `/help` vẫn trả lời. Lý do: sau reboot router mạng lên chậm, bot từng chạy với dữ liệu rỗng rồi ghi đè bản sao lưu tốt trên KV.

## Cấu trúc thư mục
- `src/main.rs` — vòng lặp chính, xử lý lệnh, `respond`, nén bộ nhớ, tắt an toàn
- `src/router.rs` — prompt và phân tích kết quả phân loại; `chat_with_backups` (Groq rồi các backup) cho phân loại, `chat_for_memory` (tier `memory` rồi chuỗi đó) cho nén bộ nhớ và dọn facts; có test với máy chủ HTTP giả
- `src/llm.rs` — gọi LLM (kind `openai` và `anthropic`), tìm kiếm, đọc `usage`
- `src/store.rs` — dữ liệu người dùng, chủ đề, lưu file
- `src/config.rs` — đọc và kiểm tra `config.json`, `Policy` từng người
- `src/admin.rs`, `src/admin.html` — trang sửa cấu hình, người dùng, backup, xoá dữ liệu
- `src/telegram.rs`, `src/format.rs` — Telegram (HTML, có dự phòng văn bản thường), cắt tin, bỏ code
- `src/kv.rs`, `src/backup.rs` — sao lưu KV và gom lịch
- `src/cfusage.rs` — neuron Cloudflare dùng hôm nay
- `deploy/ai-bot.init`, `deploy/deploy.sh` — procd và script deploy router
- `start.sh`, `stop.sh` — chạy/dừng bot để test trên Ubuntu
- `PlanToDev/` — kế hoạch đã bàn, chưa làm (xem bên dưới)

## Lệnh thường dùng
```bash
cargo fmt
cargo clippy --all-targets -- -D warnings
cargo test                                   # ~122 test, vài test live bị ignore
cargo test live_web_search -- --ignored --nocapture   # gọi search thật (CLAUDE_SEARCH_MODEL=claude-haiku-5-5 để thử Claude)
cargo test live_labels -- --ignored --nocapture       # phân loại thật trên vài câu mẫu
cargo test live_neurons -- --ignored --nocapture      # đọc neuron Cloudflare thật
cargo test live_style -- --ignored --nocapture        # thử giọng trả lời (3 kiểu × vài câu), tốn token
cargo build --release
./start.sh   ./stop.sh                      # chạy/dừng bot trên Ubuntu (log /tmp/ai-bot.log)
```
Cross-compile ARM: `cargo-zigbuild` + Zig (venv `~/.local/zigenv`), target `armv7-unknown-linux-musleabihf`. Deploy: `deploy/deploy.sh root@<ip-router>`, **dừng bot trên Ubuntu trước** (hai bản cùng token Telegram sẽ tranh nhau tin).

## Việc chưa làm / chưa kiểm chứng
- Trang admin chưa được thử trên trình duyệt thật (chỉ test đơn vị và curl) và chưa thử trên router. Giới hạn từng người chưa thử với nhiều người Telegram thật.
- Chưa chạy trên router thật. Chưa thấy CI GitHub Actions chạy lần nào. Chưa thử nhiều người dùng đồng thời. Chưa thử Claude với khóa thật.
- `config.json` của chủ dự án chưa có `"timezone_offset_hours": 7` (bot đang dùng giờ UTC, "hôm nay" có thể lệch một ngày buổi sáng sớm giờ Việt Nam).
- Hạn mức tìm kiếm tính riêng từng người, nên tổng chi phí tăng theo số người.
- Ý định: một kênh dự phòng ngoài Telegram cho người không dùng được Telegram. Hướng đề nghị: trang chat web trên Cloudflare Worker, router hỏi hàng đợi định kỳ (chưa chọn, đang chờ chủ dự án trả lời lý do không dùng được Telegram). Cần tách lớp nhận/gửi tin khỏi Telegram trước.
- Kế hoạch phát triển: xem `PlanToDev/README.md`. Thứ tự đề nghị: ghi log quyết định (03) → bộ mẫu phân loại (01) → học từ phản hồi `/sai`, `/deep` (02) → đo → tự học thật (04).

## Bài học đã gặp (tránh lặp lại)
- Test live đọc `config.json` của máy dev (hoặc `TEST_CONFIG`), model thật là model trong file đó. Config dev (và router, vì deploy chép sang) trỏ các tier trả lời về Claude, nên kết quả test không đại diện cho Cloudflare/DeepSeek theo cấu hình mẫu. Báo rõ model nào được dùng khi báo cáo test.
- Config chỉ đọc lúc khởi động: đổi trên trang admin xong phải bấm Khởi động lại.
- DeepSeek search tốn 8–13k token mỗi câu, ước lượng ban đầu 500–1500 là sai. Phải thêm ngày hôm nay vào prompt.
- Bộ phân loại: định nghĩa `casual` từng quá hẹp nên câu "bạn là ai?" đi sang DeepSeek. Mỗi lần sửa `CLASSIFY_PROMPT` cần chạy lại `live_labels`.
- Test chạy thật tốn token và cần `config.json`, nên đều đánh `#[ignore]`.
- Dùng cùng một token Telegram ở hai nơi cùng lúc sẽ mất tin.
- Bot "quên mạch" (2026-12-04): bộ phân loại nhỏ gán nhầm chủ đề, mà model trả lời chỉ thấy tin của chủ đề đó; một lần nhầm kéo theo các tin sau. Đã bỏ lọc ngữ cảnh theo chủ đề. Tóm tắt và facts cũng từng ghi sai vì diễn giải câu trả lời cộc lốc; prompt nén đã dặn chỉ ghi khi người dùng nói rõ. Trên router, facts từng đầy 60 mục toàn trùng, mâu thuẫn và kiến thức chung; dọn facts và tier `memory` ra đời từ đó. `cargo test live_memory -- --ignored --nocapture` so Groq với tier `memory` trên dữ liệu tự dựng (3 lần mỗi bên: Haiku sát mong muốn hơn, chưa đủ để kết luận). Facts cộc lốc kiểu "không còn dùng Wine" (mất ngữ cảnh khi nén) từng bị model trả lời ghép thành "bình Wine"; prompt nén, dọn facts và hệ thống đã dặn facts phải tự đủ nghĩa và không ghép mục không liên quan.
