# Bộ mẫu kiểm tra bộ phân loại

**Trạng thái:** chưa làm

## Vấn đề
Bộ phân loại (Cloudflare) đang được kiểm tra bằng vài câu chọn tay (test `live_labels` trong `src/router.rs`, 9 câu). Không đủ để biết sửa prompt làm tốt lên hay tệ đi.

## Không có bộ sẵn
Các bộ công khai không khớp nhãn của bot (`casual/social/technical/research`, chủ đề cũ/mới, code, search). PhoATIS (tiếng Việt, 5.871 câu) chỉ nói về đặt vé máy bay, giấy phép ghi "unknown". Các bộ CLINC150, Banking77, MASSIVE chưa xác nhận có bản tiếng Việt.

## Kế hoạch
1. Lấy câu hỏi thật từ lịch sử Telegram (`/tmp/ai-bot`, bản sao trên KV).
2. Viết thêm khoảng 150–200 câu tiếng Việt đủ các nhãn, kèm nhãn mong muốn.
3. Người dùng duyệt lại các câu gán sai hoặc mơ hồ (bước quan trọng nhất, vì bộ do Claude viết có thể thiên lệch).
4. Lưu thành file mẫu trong repo (ví dụ `tests/labels.tsv`), biến `live_labels` thành bài kiểm tra chạy thật trên cả file và in độ chính xác theo từng nhãn.

## Lưu ý
- Mỗi lần sửa `CLASSIFY_PROMPT` thì chạy lại để so sánh.
- Làm trước kế hoạch 02 và 03, vì chúng cần bộ này để đo hiệu quả.
