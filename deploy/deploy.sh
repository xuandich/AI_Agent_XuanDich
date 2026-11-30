#!/bin/sh
# Usage: deploy/deploy.sh root@192.168.1.1
# Optional: ROUTER_ADMIN_LISTEN="192.168.2.1:8088,10.0.0.1:8088" sets admin.listen on the router
# (the dev config uses 127.0.0.1, which the router's LAN could not reach).
# Builds the ARM binary, makes a router-specific copy of config.json
# (data_dir=/tmp/ai-bot) and installs everything over scp/ssh.
set -eu
ROUTER="${1:?usage: deploy/deploy.sh user@router-ip}"
cd "$(dirname "$0")/.."
. "$HOME/.cargo/env"
export PATH="$HOME/.local/zigenv/bin:$PATH"

cargo zigbuild --release --target armv7-unknown-linux-musleabihf
BIN=target/armv7-unknown-linux-musleabihf/release/ai-bot

TMP_CFG="$(mktemp)"
trap 'rm -f "$TMP_CFG"' EXIT
python3 -I -c '
import json, os, sys
c = json.load(open("config.json"))
c["data_dir"] = "/tmp/ai-bot"
listen = [a.strip() for a in os.environ.get("ROUTER_ADMIN_LISTEN", "").split(",") if a.strip()]
if listen and c.get("admin"):
    c["admin"]["listen"] = listen
json.dump(c, open(sys.argv[1], "w"), indent=2, ensure_ascii=False)
' "$TMP_CFG"

ssh "$ROUTER" 'mkdir -p /etc/ai-bot'
# stop first so the running binary can be replaced
ssh "$ROUTER" '/etc/init.d/ai-bot stop 2>/dev/null || true'
# keep the previous binary and config so a bad deploy can be rolled back
ssh "$ROUTER" '
  [ -f /usr/bin/ai-bot ] && cp -p /usr/bin/ai-bot /usr/bin/ai-bot.old
  [ -f /etc/ai-bot/config.json ] && cp -p /etc/ai-bot/config.json /etc/ai-bot/config.json.before-deploy
  true
'
scp -O "$BIN" "$ROUTER:/usr/bin/ai-bot"
scp -O "$TMP_CFG" "$ROUTER:/etc/ai-bot/config.json"
scp -O deploy/ai-bot.init "$ROUTER:/etc/init.d/ai-bot"
ssh "$ROUTER" '
  chmod 755 /usr/bin/ai-bot /etc/init.d/ai-bot
  chmod 600 /etc/ai-bot/config.json
  for f in /usr/bin/ai-bot /etc/ai-bot/ /etc/init.d/ai-bot; do
    grep -qxF "$f" /etc/sysupgrade.conf 2>/dev/null || echo "$f" >> /etc/sysupgrade.conf
  done
  /etc/init.d/ai-bot enable
  /etc/init.d/ai-bot start
  sleep 2
  logread -e ai-bot | tail -5
'
