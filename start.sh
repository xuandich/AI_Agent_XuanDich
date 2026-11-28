#!/bin/sh
# Chạy bot ở nền trên máy này (để test). Dừng bằng ./stop.sh
cd "$(dirname "$0")" || exit 1
BIN=./target/release/ai-bot
LOG=/tmp/ai-bot.log

if pgrep -x ai-bot >/dev/null; then
    echo "Bot đang chạy rồi (PID $(pgrep -x ai-bot)). Dùng ./stop.sh trước."
    exit 1
fi
if [ ! -x "$BIN" ]; then
    echo "Chưa có $BIN. Chạy: cargo build --release"
    exit 1
fi
if [ ! -f config.json ]; then
    echo "Thiếu config.json (copy từ config.example.json rồi điền khóa)."
    exit 1
fi

nohup "$BIN" config.json >"$LOG" 2>&1 &
sleep 2
if pgrep -x ai-bot >/dev/null; then
    echo "Đã chạy (PID $(pgrep -x ai-bot)). Log: tail -f $LOG"
else
    echo "Bot thoát ngay sau khi chạy. Xem lỗi:"
    cat "$LOG"
    exit 1
fi
