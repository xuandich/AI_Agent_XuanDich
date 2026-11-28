# Học từ phản hồi của người dùng

**Trạng thái:** chưa làm. Nên làm cùng 01 và 03.

## Ý tưởng
Không huấn luyện model. Bot lưu các "bài học" nhỏ rồi chèn vào prompt phân loại như ví dụ (few-shot). Phân loại chạy trên Cloudflare nên vẫn miễn phí.

## Tín hiệu
- Chắc chắn: lệnh `/sai` ngay sau một câu trả lời (về sau có thể thêm nút 👎, cần xử lý `callback_query` trong `src/telegram.rs`).
- Ngầm, ít chắc: dùng `/deep` ngay sau câu vừa hỏi, hoặc hỏi lại gần như cùng câu. Chỉ thành bài học sau khi lặp lại vài lần, vì người dùng có thể dùng `/deep` chỉ vì tò mò.

## Cách làm
1. Bài học = (câu hỏi cắt ngắn, nhãn nên có). Ví dụ `"so sánh A và B" → research`.
2. Tối đa khoảng 30 bài, loại bài cũ nhất. Lưu trong `UserData` nên được sao lưu lên KV.
3. Khi phân loại câu mới, chọn 3–5 bài có từ khóa giống nhất và chèn vào prompt (thêm khoảng 100–150 token ở Cloudflare).
4. Lệnh `/lessons` để xem, `/forget` để xoá. Ghi vào README.

## Giới hạn cần nhớ
- Chỉ cải thiện các tình huống đã được sửa. Câu hoàn toàn mới vẫn dựa vào prompt gốc.
- Tín hiệu ngầm có thể sai và làm bot học nhầm, nên phải có cách xoá bài học xấu.
- Cần đo hiệu quả bằng bộ mẫu ở kế hoạch 01.
