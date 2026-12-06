#!/usr/bin/env bash
# Provisions cboard-relay + Caddy on an Oracle Cloud Always Free Ubuntu VM (ARM64 or AMD64).
# Usage: sudo RELAY_DOMAIN=relay.yourdomain.com bash setup-oracle-ubuntu.sh
set -euo pipefail

RELAY_DOMAIN="${RELAY_DOMAIN:-relay.example.com}"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

echo "==> Installing Caddy and prerequisites"
apt-get update -y
apt-get install -y debian-keyring debian-archive-keyring apt-transport-https curl ufw
curl -1sLf 'https://dl.cloudsmith.io/public/caddy/stable/gpg.key' \
  | gpg --dearmor -o /usr/share/keyrings/caddy-stable-archive-keyring.gpg
curl -1sLf 'https://dl.cloudsmith.io/public/caddy/stable/debian.deb.txt' \
  > /etc/apt/sources.list.d/caddy-stable.list
apt-get update -y
apt-get install -y caddy

echo "==> Opening ports 80 and 443 in firewall (iptables + ufw)"
if command -v ufw >/dev/null 2>&1; then
  ufw allow 80/tcp || true
  ufw allow 443/tcp || true
fi
iptables -I INPUT 6 -m state --state NEW -p tcp --dport 80 -j ACCEPT || true
iptables -I INPUT 6 -m state --state NEW -p tcp --dport 443 -j ACCEPT || true
if command -v netfilter-persistent >/dev/null 2>&1; then
  netfilter-persistent save || true
fi

echo "==> Creating cboard system user and /var/lib/cboard-relay"
id -u cboard >/dev/null 2>&1 || useradd --system --home /var/lib/cboard-relay --shell /usr/sbin/nologin cboard
mkdir -p /var/lib/cboard-relay
chown -R cboard:cboard /var/lib/cboard-relay
chmod 750 /var/lib/cboard-relay

echo "==> Installing systemd unit and Caddyfile"
cp "${SCRIPT_DIR}/cboard-relay.service" /etc/systemd/system/cboard-relay.service
sed "s/relay\\.example\\.com/${RELAY_DOMAIN}/g" "${SCRIPT_DIR}/Caddyfile" > /etc/caddy/Caddyfile

systemctl daemon-reload
systemctl enable caddy
systemctl restart caddy

if [ -x /usr/local/bin/cboard-relay ]; then
  systemctl enable cboard-relay
  systemctl restart cboard-relay
  echo "==> cboard-relay started behind https://${RELAY_DOMAIN}"
else
  echo "==> Next: download cboard-relay-linux-$(uname -m).tar.gz from GitHub Releases,"
  echo "    extract cboard-relay to /usr/local/bin/cboard-relay, then run:"
  echo "    sudo systemctl enable --now cboard-relay"
fi
