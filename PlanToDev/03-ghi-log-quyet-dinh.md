# Ghi log quyết định để có dữ liệu học

**Trạng thái:** chưa làm. Làm đầu tiên, vì 04 cần dữ liệu này.

## Mục tiêu
Có dữ liệu thật sau 1–2 tuần để quyết định có nên làm tự học (04) hay không. Hiện tại chưa có số liệu nào cho biết cách nào hiệu quả.

## Cần ghi mỗi câu hỏi
- Thời điểm, câu hỏi (cắt ngắn), nhãn tier, topic (cũ/mới), cờ code, cờ search.
- Model thực sự trả lời (có thể là model dự phòng), số token vào/ra.
- Kết quả: lỗi hay không, có dùng fallback không.
- Sau này: có `/sai` hoặc `/deep` ngay sau đó không.

## Lưu ý
- File nhỏ, nằm trong `data_dir` (RAM `/tmp/ai-bot`), giới hạn số dòng để không phình. Cân nhắc sao lưu lên KV như dữ liệu khác.
- Không ghi nội dung câu trả lời, chỉ ghi metadata, để tiết kiệm dung lượng và tránh lộ riêng tư.
