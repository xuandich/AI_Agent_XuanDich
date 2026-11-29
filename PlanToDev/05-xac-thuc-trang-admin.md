# Xác thực mạnh hơn cho trang cấu hình

**Trạng thái:** hoãn, chưa làm. Hiện trang admin chỉ dùng mật khẩu (HTTP Basic) trên IP LAN, đủ cho một người quản trị trong mạng gia đình.

## Vì sao hoãn
- Router nằm trong LAN, người dùng chỉ nói chuyện với bot qua Telegram và không có đường tới trang admin.
- Router chặn kết nối từ Internet vào theo mặc định; chỉ cần không mở cổng 8088 ra WAN.
- Rủi ro còn lại: thiết bị khác trong LAN (khách, IoT bị nhiễm) vào được trang. Mật khẩu dài là đủ chặn.

## Việc nên làm ngay, không cần code
- Đặt `admin.password` dài, ngẫu nhiên (≥16 ký tự) khi lên router.
- Không port-forward cổng admin, không đặt `listen` là `0.0.0.0`.

## Các hướng khi cần mạnh hơn (theo thứ tự đề nghị)
1. **SSH tunnel:** `listen` là `127.0.0.1:8088` trên router, vào bằng `ssh -L 8088:127.0.0.1:8088 root@<ip-router>`. Dùng khóa SSH sẵn có, mã hoá đường truyền, đóng cổng với cả LAN. Code cần: cho bỏ trống `password` khi `listen` là loopback (vẫn bắt buộc nếu là IP khác), thêm test, ghi lệnh tunnel vào README.
2. **TOTP (Google Authenticator):** lớp thứ hai bên cạnh mật khẩu, mã dùng một lần nên bắt gói tin cũng không dùng lại được. Cần HMAC-SHA1 (`ring` đã có sẵn) và base32, bí mật TOTP trong config (che `********`), màn hình hiện mã QR/chuỗi lúc cài, phiên đăng nhập bằng cookie thay cho HTTP Basic. Router cần đồng hồ đúng (NTP). Chỉ đáng làm nếu mở trang ra ngoài loopback, và nên đi kèm HTTPS.
3. **Ký thử thách bằng khóa SSH:** trang hiện chuỗi dùng một lần, người dùng chạy `ssh-keygen -Y sign` rồi dán chữ ký; bot kiểm tra Ed25519 với `admin.authorized_keys`. Nhiều thao tác, vẫn HTTP thường; kém hấp dẫn hơn cách 1.

## Không làm
- WebAuthn/passkey: đòi HTTPS, trang đang chạy HTTP trong LAN.

## Ghi chú
- TOTP và khóa SSH đều không mã hoá đường truyền: cookie phiên và nội dung trang vẫn đi chữ thường trong LAN. Chỉ tunnel hoặc HTTPS giải quyết được.
