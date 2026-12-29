#!/usr/bin/env bash
# v2-install.sh — установка панели angry-box v2 на Linux-сервер.
#
# Использование:
#   ./install.sh                    # из распакованного tarball (рядом ./angry-box)
#   curl -fsSL <tarball-url> | ...  # или скачайте, распакуйте, запустите
#
# Что делает: бинарь → /usr/local/bin/angry-box, systemd unit angry-box.service
# (serve на 127.0.0.1:8080, store /var/lib/angry-box/store.json), enable+start.
# Пароль первого запуска печатается в журнал: journalctl -u angry-box.
#
# Доступ извне — через реле панели (панель-нода caddy → panel.<домен>) либо
# ssh-туннель: ssh -L 8080:127.0.0.1:8080 <server>.
set -euo pipefail

if [ "$(id -u)" != "0" ]; then
  echo "ERROR: запуск от root (systemd unit + /var/lib/angry-box)" >&2
  exit 1
fi

BIN_SRC="./angry-box"
if [ ! -f "$BIN_SRC" ]; then
  echo "ERROR: не найден ./angry-box — запустите из распакованного tarball" >&2
  exit 1
fi

echo "==> бинарь → /usr/local/bin/angry-box"
install -m 0755 "$BIN_SRC" /usr/local/bin/angry-box

echo "==> store dir /var/lib/angry-box"
mkdir -p /var/lib/angry-box

echo "==> systemd unit angry-box.service"
cat > /etc/systemd/system/angry-box.service <<'UNIT'
[Unit]
Description=angry-box v2 — панель-швейцарский нож (SSH-конфигуратор, бот, подписки)
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
WorkingDirectory=/var/lib/angry-box
ExecStart=/usr/local/bin/angry-box serve
Restart=on-failure
RestartSec=5
# Панель держит SSH-ключи и деплоит на ноды: root + полный net — hardening
# (NoNewPrivileges и пр.) будет отдельным срезом, см. CTO-review.
NoNewPrivileges=false

[Install]
WantedBy=multi-user.target
UNIT

systemctl daemon-reload
systemctl enable angry-box.service
systemctl restart angry-box.service

sleep 2
echo "==> статус:"
systemctl is-active angry-box.service || true
echo ""
echo "Готово. Панель: http://127.0.0.1:8080 (loopback)."
echo "Пароль первого запуска: journalctl -u angry-box | grep PANEL_PASSWORD"
echo "Доступ извне: реле через панель-ноду caddy (panel.<домен>) или ssh -L 8080:127.0.0.1:8080 <server>."
