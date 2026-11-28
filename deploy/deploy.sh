#!/bin/sh
# Usage: deploy/deploy.sh root@192.168.1.1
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
import json, sys
c = json.load(open("config.json"))
c["data_dir"] = "/tmp/ai-bot"
json.dump(c, open(sys.argv[1], "w"), indent=2, ensure_ascii=False)
' "$TMP_CFG"

ssh "$ROUTER" 'mkdir -p /etc/ai-bot'
# stop first so the running binary can be replaced
ssh "$ROUTER" '/etc/init.d/ai-bot stop 2>/dev/null || true'
scp "$BIN" "$ROUTER:/usr/bin/ai-bot"
scp "$TMP_CFG" "$ROUTER:/etc/ai-bot/config.json"
scp deploy/ai-bot.init "$ROUTER:/etc/init.d/ai-bot"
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
