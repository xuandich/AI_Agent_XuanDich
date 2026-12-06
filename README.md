# AI_Agent_XuanDich

Bot Telegram viết bằng Rust, chạy trên router **Linksys WRT1200AC (OpenWrt)**. Bot không chạy model cục bộ: mọi câu hỏi được phân loại rồi gửi tới LLM qua API, tiết kiệm chi phí bằng cách dùng model rẻ hoặc miễn phí cho câu đơn giản.

- Binary tĩnh khoảng 1,4 MB (ARMv7 musl), chỉ dùng thư viện blocking `ureq`, không có `tokio`.
- Không cần mở port: bot gọi ra ngoài `api.telegram.org` bằng long-polling.
- Dữ liệu hội thoại nằm trong RAM của router và được sao lưu lên Cloudflare KV.

## Kiến trúc

```
Telegram ──long-poll──▶ ai-bot (router) ──▶ phân loại ──▶ LLM API ──▶ trả lời
                            │
                            ├─ lịch sử theo user:  /tmp/ai-bot/<chat_id>/history.json (RAM)
                            └─ sao lưu bền:        Cloudflare KV (tự khôi phục khi khởi động)
```

### Định tuyến (cascade)

| Tier | Dùng cho | Mặc định |
|---|---|---|
| `classify` | Phân loại mỗi tin nhắn (và nén bộ nhớ nếu không có tier `memory`) | Cloudflare `@cf/openai/gpt-oss-20b` |
| `memory` (tùy chọn) | Nén bộ nhớ và dọn facts, việc hiếm nên đáng dùng model tốt hơn | Không đặt thì dùng chuỗi `classify`; ví dụ Claude Haiku, `effort` `low` |
| `casual` | Chào hỏi, câu ngắn | Cloudflare `gpt-oss-20b` |
| `social` | Đời sống, trò chuyện | DeepSeek `deepseek-chat` |
| `technical` | Code, debug, mạng | DeepSeek `deepseek-chat` |
| `research` | Phân tích sâu | DeepSeek `deepseek-reasoner` |

- Bộ phân loại thấy **danh sách chủ đề hiện có** và **lượt trao đổi gần nhất**. Chỉ với một lượt gọi (Cloudflare, miễn phí), nó trả ba nhãn: loại câu hỏi (tier), **chủ đề** mà tin nhắn thuộc về (số id của một chủ đề đã có, hoặc `new`) và có yêu cầu code hay không. Nhờ vậy câu nối tiếp ngắn ("còn cái thứ hai?") và cả việc quay lại một chủ đề cũ ("quay lại chuyện router…") đều được xếp đúng.
- **Không tự ý gửi code** (để đỡ tốn token): cùng lượt gọi phân loại còn cho biết người dùng có **yêu cầu code rõ ràng** trong tin này không (viết, sửa, cho ví dụ code, script, câu lệnh cụ thể, hoặc dán code và nhờ sửa). Nếu không, model được dặn chỉ giải thích bằng lời (được nêu tên lệnh hoặc hàm trong câu) và hỏi người dùng có muốn xem code không; nếu model vẫn trả khối code, bot lược bỏ khối đó trước khi gửi. Một câu hỏi chỉ "có thể giải bằng code" ("làm sao…", "tại sao…", "…thế nào?") không được tính là yêu cầu code. Khi không chắc, bot coi là **chưa** yêu cầu; muốn xem code, chỉ cần nhắn "cho mình code".
- **Tìm kiếm internet (hỏi trước khi tìm):** bộ phân loại còn cho biết câu hỏi có cần **thông tin mới từ internet** không (tin tức, giá cả, thời tiết, "mới nhất", "hôm nay"…). Nếu có, bot **chưa tìm ngay** mà hỏi bạn trước, vì mỗi lần tìm tốn khoảng 10 nghìn token đầu vào: *"Câu này cần thông tin mới… Nhắn **có** để mình tìm, hoặc **không** để mình trả lời bằng kiến thức sẵn có."* Tin nhắn kế tiếp là "có / ok / tìm đi" thì bot tìm, "không / thôi" thì trả lời không tìm, còn nếu là một câu hỏi khác thì câu đang chờ bị bỏ. Chỉ các câu rất ngắn gồm từ đồng ý hoặc từ chối mới được hiểu là trả lời, nên "có nên mua vàng không?" không bị nhầm. Lệnh `/search <câu hỏi>` là bạn đã chủ động yêu cầu nên bot tìm luôn. Bot dùng công cụ tìm kiếm có sẵn của DeepSeek (`deepseek_web_search`, chạy phía server, tắt chế độ suy nghĩ), trả lời kèm tối đa 5 link nguồn, và có trần số lượt mỗi tháng (`web_search.monthly_limit`, mặc định 30); chỉ lượt tìm thật sự đã chạy mới bị tính. Nếu tìm kiếm lỗi, bot trả lời từ kiến thức sẵn có và nói rõ. Mọi lượt gọi đều kèm **ngày hôm nay** để model không lấy tin cũ làm tin mới.
- Provider **Claude** đã được hỗ trợ sẵn nhưng đang tắt (`"enabled": false`). Tier nào trỏ tới provider đang tắt sẽ tự dùng provider của `social`. Muốn bật lại, đặt `enabled: true`, điền key và đổi `provider` của tier.
- **Fallback:** nếu provider của một tier bị lỗi, bot thử lại một lần bằng provider của `fallback_tier` (mặc định `casual`, tức Cloudflare miễn phí), miễn là khác provider vừa lỗi.

### Bộ nhớ hội thoại

Bộ nhớ được **tách theo chủ đề**. Mỗi chủ đề có id, một cái tên và một tóm tắt riêng; mỗi tin nhắn được gắn vào một chủ đề. Mỗi lượt gửi cho LLM gồm: **sự thật đã nhớ về bạn** + **tóm tắt của chủ đề được chọn** + **toàn bộ tin đang lưu theo thứ tự thời gian** (không lọc theo chủ đề) + câu hỏi mới. Chủ đề do một model nhỏ đoán nên có thể sai; vì mạch hội thoại không phụ thuộc vào nhãn đó, đoán sai chỉ làm lệch bản tóm tắt dài hạn chứ không làm bot quên chuyện vừa nói. Kích thước phần gửi đi có giới hạn cứng:

| Thành phần | Giới hạn |
|---|---|
| Tin gửi làm ngữ cảnh | toàn bộ tin đang lưu (16–28 tin, tuỳ lúc nén); mỗi tin tối đa 2.000 ký tự |
| Chủ đề | tối đa 16; chủ đề lâu không dùng nhất bị loại |
| Sự thật về người dùng (`facts`) | tối đa 60 mục, chỉ thêm mới (xoá bằng `/forget`) |
| Tóm tắt mỗi chủ đề | khoảng 300 từ |
| Lịch sử lưu trên máy | tối đa 60 tin, mỗi tin tối đa 4.000 ký tự |

- **Hạn chế chủ đề na ná nhau:** bộ phân loại được dặn chọn chủ đề có sẵn khi còn nghi ngờ, chỉ nói `new` khi rõ ràng khác mọi chủ đề đã có. Nếu vẫn nói `new`, bot so tên chủ đề mới với các chủ đề cũ (so từ khoá chung, bỏ từ thừa như "làm sao", "thế nào"; cần chung ít nhất 2 từ và ít nhất 60% tổng số từ khoá) và dùng lại chủ đề cũ nếu giống rõ ràng. Lần nén đầu tiên, model đặt lại tên ngắn gọn cho chủ đề để lần phân loại sau dễ khớp hơn. Câu chào và nói chuyện phiếm (`casual`) không bao giờ tạo chủ đề mới.
- Khi lưu đủ 28 tin, các tin cũ (giữ lại 16 tin gần nhất) được gộp vào bộ nhớ dài hạn bằng tier `memory` nếu có (không thì `classify`; lỗi thì thử các backup), **mỗi chủ đề một lượt gọi**: sự thật **mới** về người dùng (tên, thiết bị, sở thích rõ ràng) vào `facts`, còn dự án, quyết định, việc dang dở vào tóm tắt của chủ đề. Các lượt `casual` và lượt gọi lỗi được bỏ qua khi tóm tắt.
- **Dọn facts:** trước mỗi lần nén, nếu có từ 30 facts trở lên, model được nhờ chỉ ra những mục cần bỏ (trùng ý, mâu thuẫn với mục mới hơn, không phải về người dùng, số đo nhất thời). Mục nào không bị nêu số thì giữ nguyên chữ, và nếu model đề nghị bỏ quá 70% thì bot bỏ qua cả lượt. Dọn trước để danh sách đầy (60 mục) không đẩy mất facts tốt khi có facts mới.
- Nếu việc nén của một chủ đề lỗi, các tin cũ của chủ đề đó được **giữ lại** để thử lại sau vài tin nữa (không thử mỗi tin), các chủ đề khác vẫn được nén bình thường. Nếu vẫn lỗi cho tới khi chạm giới hạn 60 tin thì các tin cũ nhất bị loại.
- Dữ liệu từ phiên bản trước (một tóm tắt chung) được tự động chuyển thành một chủ đề tên "Hội thoại trước đây".
- Khi một lượt gọi LLM lỗi, câu hỏi vẫn được lưu để "thử lại đi" có ngữ cảnh.
- Mọi thay đổi được đẩy lên **Cloudflare KV** theo kiểu debounce: tối đa một lần mỗi `backup_interval_secs` (mặc định 60 giây) cho mỗi user. Khi nhận SIGTERM, bot đẩy nốt phần chưa gửi trước khi thoát.
- Khi khởi động, user nào chưa có file local sẽ được khôi phục từ KV. Nếu mạng chưa sẵn sàng (router vừa boot), bot thử lại khoảng một phút. Người nào vẫn chưa đọc được KV thì bot chưa trả lời họ (báo "bộ nhớ đang đồng bộ") và không ghi gì lên KV cho tới khi đọc được, để không ghi đè bản sao lưu bằng dữ liệu rỗng.

### Lệnh

| Lệnh | Tác dụng |
|---|---|
| `/start`, `/help` | Danh sách lệnh |
| `/usage` | Quota tháng, số câu theo từng loại, số lượt tìm kiếm đã dùng và neuron Cloudflare đã dùng hôm nay (cần token có quyền Account Analytics: Read) |
| `/topics` | Xem các chủ đề bot đang theo dõi |
| `/reset` | Xoá lịch sử, các chủ đề và tóm tắt (giữ `facts`) |
| `/facts` | Xem những gì bot nhớ về bạn |
| `/forget` | Xoá `facts` |
| `/search <câu hỏi>` | Tìm trên internet ngay, không hỏi lại (tốn nhiều token) |
| `/deep <câu hỏi>` | Ép dùng tier `research` (model mạnh nhất) cho câu này, khi bộ phân loại chọn nhầm |

Trong lúc chờ model, bot giữ trạng thái "đang gõ…"; với tier `research` nó còn nhắn trước rằng có thể mất tới một phút. Code trong câu trả lời được hiển thị dạng khối mã (Telegram HTML); nếu Telegram từ chối định dạng, bot gửi lại dạng văn bản thường.

### Đa người dùng

- Chỉ các `chat_id` trong `users` (đang bật) hoặc `allowed_chat_ids` được trả lời; tin của người khác bị bỏ qua. Dữ liệu mỗi người nằm riêng (file `<chat_id>/history.json`, khóa KV `user_<chat_id>`), không lẫn vào nhau.
- Mỗi user có một thread xử lý riêng: một lượt gọi LLM chậm của người này không làm người khác phải chờ, còn tin của cùng một người vẫn được xử lý đúng thứ tự.
- Quota theo tháng cho từng user (`monthly_quota`); thời điểm reset tính theo `timezone_offset_hours`.
- Giới hạn riêng từng người (mục `users`, sửa trên trang cấu hình): số câu, số lượt tìm kiếm, số token mỗi tháng, có cho dùng `/deep` hay không. Ô bỏ trống thì dùng mặc định chung.
- Token chỉ tính lượt gọi model trả lời (không tính phân loại và tóm tắt), cộng dồn theo tháng cùng quota.

## Cấu hình

Sao chép `config.example.json` thành `config.json` và điền thông tin. File này chứa khóa API nên đã nằm trong `.gitignore`; trên router hãy đặt quyền `600`.

| Khóa | Ý nghĩa |
|---|---|
| `telegram_token` | Token từ [@BotFather](https://t.me/BotFather) |
| `allowed_chat_ids` | Danh sách `chat_id` được phép dùng với giới hạn mặc định (lấy bằng [@userinfobot](https://t.me/userinfobot)). Có thể để trống nếu đã dùng `users` |
| `users` | Danh sách người dùng có tên và giới hạn riêng: `chat_id`, `name`, `enabled` (mặc định `true`), `monthly_quota`, `search_limit` (0 = không giới hạn), `monthly_tokens` (0 hoặc bỏ trống = không giới hạn), `monthly_budget_usd` (hạn mức chi phí ước tính; trống = mặc định chung, 0 = không giới hạn), `allow_deep` (mặc định `true`), `auto_search` (mặc định `false`; `true` = không hỏi có/không, và mọi câu (trừ chào hỏi và `/deep`) được gắn công cụ tìm để model tự quyết có tìm hay không; trần tìm kiếm vẫn áp dụng, token của lượt tìm vẫn tính vào hạn mức), `allow_images` (mặc định `true`; `false` = từ chối ảnh người này gửi), `style` (giọng trả lời: `doi_thuong` mặc định, `tinh_cam`, `hai_huoc`). Mục nào bỏ trống thì dùng mặc định chung. Nếu một `chat_id` có ở cả hai nơi thì `users` thắng (nên `enabled: false` chặn được người đó). Phải còn ít nhất một người được phép, `chat_id` không được trùng |
| `admin` | Trang sửa cấu hình (xem mục "Trang cấu hình"): `listen` (dạng `IP:cổng`, hoặc danh sách `["IP1:cổng", "IP2:cổng"]` để nghe trên nhiều địa chỉ của router; địa chỉ nào chưa bind được, ví dụ giao diện VPN lên sau khi bot khởi động, thì được thử lại mỗi 15 giây và ghi log) và `password` (tối thiểu 8 ký tự). Bỏ mục này để không mở trang |
| `data_dir` | Thư mục lưu lịch sử. Trên router nên là `/tmp/ai-bot` (RAM) để không hao flash |
| `monthly_quota` | Số câu tối đa mỗi user mỗi tháng (mặc định 500; `0` = không giới hạn) |
| `monthly_budget_usd`, `pricing` | Hạn mức chi phí ước tính mỗi user mỗi tháng (USD; `0` = không giới hạn). Bot tự tính từ token từng model nhân giá trong `pricing` (USD cho 1 triệu token, `input`/`output`, điền tay theo bảng giá nhà cung cấp). Model không có trong `pricing` tính là miễn phí (Cloudflare) |
| `backup_interval_secs` | Khoảng cách tối thiểu giữa hai lần đẩy KV của một user (mặc định 60) |
| `fallback_tier` | Tier dùng để thử lại khi provider chính lỗi (mặc định `casual`) |
| `timezone_offset_hours` | Lệch múi giờ so với UTC để tính reset quota (Việt Nam: `7`, mặc định `0`) |
| `web_search` | Tìm kiếm internet: `provider` (DeepSeek kiểu `openai`, hoặc Claude kiểu `anthropic` dùng công cụ tìm kiếm của Anthropic, tối đa 2 lượt mỗi câu), `model` (mặc định `deepseek-flash`; với Claude đặt ví dụ `claude-haiku-5-5`), `monthly_limit` (số lượt mỗi người mỗi tháng, mặc định 30; `0` = không giới hạn), `usd_per_search` (phí mỗi lần tìm, cộng vào chi phí ước tính ngoài token; mặc định 0,01 $ với Claude, 0 với DeepSeek). Bỏ mục này để không bao giờ tìm |
| `kv` | Cloudflare KV: `account_id`, `namespace_id`, `api_token`. Bỏ mục này để chạy chỉ với dữ liệu local |
| `providers` | Danh sách provider: `kind` (`openai` hoặc `anthropic`), `base_url`, `api_key`, `enabled` |
| `tiers` | Gán `provider` và `model` cho `classify`, `casual`, `social`, `technical`, `research` (và tùy chọn `memory`, `classify_backup`, `classify_backup2`, `classify_backup3`). Có thể thêm `max_tokens` cho từng tier (mặc định 1024 / 1024 / 2048 / 4096 / 8192); model suy luận dùng một phần số này để "suy nghĩ", đặt quá thấp sẽ không ra đáp án |

**Giọng trả lời (`style` trong `users`)** — chọn trên trang cấu hình hoặc sửa thẳng trong `config.json`. Bot luôn xưng "tôi", gọi bạn là "bạn".

| `style` | Cảm giác | Ví dụ |
|---|---|---|
| `doi_thuong` (mặc định) | Bình dị, nói chuyện hằng ngày, đi thẳng vào vấn đề | Hỏi "mệt quá" → "Vậy bạn nghỉ chút đi. Cần gì thì cứ nhắn tôi." |
| `tinh_cam` | Ấm áp, quan tâm, ghi nhận cảm xúc trước | Hỏi "mệt quá" → "Nghe là biết bạn vất vả rồi. Có gì cứ kể tôi nghe nhé, hoặc nghỉ một chút cũng tốt." |
| `hai_huoc` | Dí dỏm, thỉnh thoảng đùa nhẹ; không đùa khi bạn buồn hoặc hỏi chuyện nghiêm túc | Hỏi "chào" → "Chào bạn! Tôi đang trực ca trong cái router đây, nóng nhưng vẫn tỉnh." |

Mỗi người cũng tự đổi được ngay trong chat bằng lệnh `/style` (xem danh sách và giọng đang dùng), `/style tình cảm`, `/style hài hước`, `/style đời thường` (gõ có dấu hay không đều được). Lựa chọn này được lưu cùng dữ liệu người dùng (sao lưu lên KV, không mất khi reboot), có hiệu lực ngay, và **thắng** `style` trong `config.json`; `style` trong config chỉ là giọng mặc định cho người chưa tự chọn. Sửa `style` trong config thì phải khởi động lại bot.

### Chuẩn bị tài khoản

1. **Telegram:** tạo bot bằng `/newbot` với @BotFather, lấy token.
2. **Cloudflare:** lấy Account ID; tạo một KV namespace (Storage & Databases → KV); tạo API token (My Profile → API Tokens → Custom Token) với quyền `Account · Workers AI · Edit` và `Account · Workers KV Storage · Edit`.
3. **DeepSeek:** tạo API key tại platform.deepseek.com (có thể cần nạp tiền).

## Chạy trên máy phát triển

```sh
cargo test
cargo run --release -- config.json
```

Yêu cầu Rust stable. Chỉ chạy **một** bản bot cho mỗi token Telegram, nếu không `getUpdates` sẽ xung đột.

## Build cho router

Cross-compile sang `armv7-unknown-linux-musleabihf` bằng [cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild) (Zig làm linker và C compiler cho `ring`):

```sh
rustup target add armv7-unknown-linux-musleabihf
pip install ziglang && cargo install cargo-zigbuild --locked
cargo zigbuild --release --target armv7-unknown-linux-musleabihf
# -> target/armv7-unknown-linux-musleabihf/release/ai-bot
```

## Deploy lên router

Router cần truy cập SSH. Từ máy phát triển (đã có `config.json`):

```sh
deploy/deploy.sh root@192.168.1.1
```

Script sẽ build, tạo bản cấu hình cho router với `data_dir=/tmp/ai-bot`, copy binary, config và init script (`/etc/init.d/ai-bot`) qua `scp`, thêm các file vào `/etc/sysupgrade.conf` để sống sót qua nâng cấp firmware, rồi bật và chạy dịch vụ dưới `procd` (tự khởi động lại khi lỗi).

```sh
logread -e ai-bot           # xem log
/etc/init.d/ai-bot restart  # khởi động lại
```

Vì flash của WRT1200AC nhỏ, dữ liệu hội thoại nằm trong RAM; sau khi reboot bot khôi phục từ KV. Phần chưa kịp sao lưu (tối đa khoảng một khoảng debounce) có thể mất nếu router mất điện đột ngột.

## Trang cấu hình

Thêm vào `config.json` mục `"admin": {"listen": "192.168.1.1:8088", "password": "…"}`, khởi động lại, rồi mở `http://<listen>/` trong trình duyệt (tên đăng nhập tùy ý, mật khẩu là `admin.password`). Trên máy Ubuntu dùng `127.0.0.1:8088`.

- **Biểu mẫu / JSON thô:** sửa mọi trường của `config.json`. Khóa bí mật hiện là `********` và không bao giờ gửi về trình duyệt; để nguyên thì giữ khóa cũ. JSON thô dùng để thêm hoặc xoá mục (provider, tier, `kv`, `web_search`…).
- **Người dùng:** thêm/bớt người, bật/tắt, giới hạn riêng, xem mức dùng tháng này (câu, lượt tìm, token) và số tin/chủ đề/facts đang nhớ. Có nút xoá hội thoại, xoá facts hoặc xoá hết dữ liệu của một người (có hiệu lực ngay, không hoàn tác; bộ đếm tháng được giữ để không lách được hạn mức).
- **Backup:** giữ 5 bản gần nhất (`config.json.bak1`…`bak5`). Mỗi lần Lưu hoặc Khôi phục, file cũ tự thành backup mới nhất, nên khôi phục cũng hoàn tác được.
- Nút **Lưu** kiểm tra bằng đúng bộ kiểm tra lúc khởi động, ghi file kiểu atomic với quyền `600`. Bot chỉ đọc cấu hình lúc khởi động nên cần bấm **Khởi động lại bot** (bot thoát sạch, procd chạy lại; trên Ubuntu phải tự chạy lại `./start.sh`).
- **Cài đặt gốc** chỉ nạp `config.example.json` vào biểu mẫu (giữ khóa bí mật và mục `admin`), chưa ghi gì cho tới khi bấm Lưu.
- Bảo mật: chỉ HTTP thường nên chỉ đặt `listen` là IP LAN (không dùng `0.0.0.0`, không mở ra WAN); mật khẩu đi qua mạng không mã hoá. Các thao tác ghi đòi header `X-Requested-With` để chặn gọi chéo trang.

## Cấu trúc mã nguồn

| File | Vai trò |
|---|---|
| `src/main.rs` | Vòng lặp long-poll, thread cho từng user, fallback, tắt an toàn |
| `src/router.rs` | Phân loại tin nhắn (kèm ngữ cảnh gần nhất) |
| `src/llm.rs` | Client cho API kiểu OpenAI (DeepSeek, Cloudflare) và Anthropic |
| `src/store.rs` | Lịch sử theo user, facts, tóm tắt cuốn chiếu, offset Telegram |
| `src/backup.rs` | Lập lịch debounce cho việc sao lưu |
| `src/kv.rs` | Đọc/ghi Cloudflare KV |
| `src/telegram.rs` | Client Telegram (token được che khỏi log, trạng thái "đang gõ") |
| `src/format.rs` | Chuyển Markdown của model sang HTML Telegram, chia tin dài |
| `src/config.rs` | Cấu hình, kiểm tra hợp lệ, chọn provider và fallback, giới hạn từng người |
| `src/admin.rs`, `src/admin.html` | Trang sửa cấu hình qua LAN (không cần SSH) |
| `deploy/` | Init script procd và script deploy |

## Bảo mật

- `config.json` chứa khóa thật: không commit, đặt quyền `600`. Nên dùng token Cloudflare với quyền tối thiểu.
- Token Telegram được che khỏi các thông báo lỗi trong log.
- Các bản sao lưu `config.json.bak*` cũng chứa khóa thật (đã nằm trong `.gitignore`, quyền `600`).
- Nếu nghi ngờ một khóa bị lộ, hãy thu hồi (revoke/roll) ngay trên dịch vụ tương ứng.

## Giới hạn hiện tại

- Chưa có tìm kiếm theo ngữ nghĩa (vector): bộ nhớ dài hạn chỉ là `facts` cộng tóm tắt ngắn của từng chủ đề, nên chi tiết chính xác của cuộc trò chuyện cũ không được giữ lại.
- Việc chọn chủ đề phụ thuộc vào model phân loại nhỏ; có thể chọn nhầm (đã có lượt trao đổi gần nhất làm lưới an toàn) hoặc tách một chủ đề thành hai. `/topics` để xem, `/reset` để bắt đầu lại.
- Bot là chatbot, chưa có công cụ để thao tác trên router.
- Provider Claude chưa được thử với khóa thật.
- Tin nhắn đang được xử lý mà bot bị tắt đột ngột có thể bị bỏ qua (giao nhận tối đa một lần để không trả lời trùng).

## Giấy phép

[MIT](LICENSE)
