# Tự học thật (không cần người dùng bấm gì)

**Trạng thái:** chưa làm. Chỉ làm sau khi có dữ liệu từ 03 và bộ mẫu 01. Quyết định theo số liệu.

Điểm nghẽn: bot cần một tín hiệu đo chất lượng. Có ba hướng.

## A. Bộ phân loại cục bộ học từ bộ phân loại Cloudflare (nhẹ)
- Lưu cặp (câu hỏi, nhãn) và tự huấn luyện Naive Bayes trên từ khoá ngay trong Rust (vài trăm dòng, vài trăm KB RAM, chạy được trên router).
- Khi đủ chắc thì bỏ qua lượt gọi Cloudflare. Khi không chắc thì vẫn hỏi Cloudflare.
- Chỉ **bắt chước** bộ phân loại hiện tại, nên lợi ích là tốc độ và ổn định, không làm chọn model tốt hơn.

## B. Giám khảo chấm câu trả lời
- Một model chấm câu trả lời. Nếu câu `casual` bị chấm kém thì lần sau câu tương tự lên `social`.
- Giám khảo yếu (gpt-oss-20b) hay chấm sai. Giám khảo mạnh (DeepSeek) tốn token.
- Giảm chi phí: chỉ chấm mẫu (ví dụ 1 trong 5 câu) và có trần mỗi ngày.

## C. Cascade: thử rẻ trước, nâng cấp khi cần
- Thử `casual` trước, giám khảo thấy chưa đạt thì gọi lại model mạnh hơn. Câu tương tự lần sau đi thẳng lên.
- Tốn thêm lượt gọi và độ trễ mỗi khi thử sai, và phụ thuộc hoàn toàn vào giám khảo.

## Rủi ro
- Dùng cá nhân, chỉ vài chục câu mỗi ngày, nên cần vài tuần mới có đủ dữ liệu.
- Học từ tín hiệu nhiễu có thể làm bot tệ đi. Phải có cách xem và xoá bài học xấu, và so với bộ mẫu 01 trước/sau.
