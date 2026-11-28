#!/bin/sh
# Dừng bot: gửi SIGTERM để bot kịp lưu và sao lưu dữ liệu lên KV rồi mới thoát.
if ! pgrep -x ai-bot >/dev/null; then
    echo "Bot không chạy."
    exit 0
fi
pkill -x ai-bot
# chờ tối đa 20 giây cho bot lưu xong
i=0
while pgrep -x ai-bot >/dev/null && [ "$i" -lt 20 ]; do
    sleep 1
    i=$((i + 1))
done
if pgrep -x ai-bot >/dev/null; then
    echo "Bot chưa thoát sau 20 giây. Ép dừng: pkill -9 -x ai-bot (có thể mất bản sao lưu mới nhất)."
    exit 1
fi
echo "Đã dừng."
