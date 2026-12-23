#!/bin/bash
# Dentro la VM: `etc-update` dall'interfaccia con un aggiornamento in sospeso
# in /etc (P48) e uno in un /etc/portage che è un symlink a directory (P47).
# Va eseguito su una VM usa e getta: sposta /etc/portage.
set -euo pipefail
B=http://127.0.0.1:8080

mkdir -p /etc/systemd/system/portuale-agent.service.d
printf '[Service]\nExecStart=\nExecStart=/usr/bin/portuale-agent --job-scope systemd --allow-root-shell\n' \
  > /etc/systemd/system/portuale-agent.service.d/20-root-shell.conf
systemctl daemon-reload
systemctl try-restart portuale-agent.service

echo vecchio > /etc/ponte-prova.conf
echo nuovo > /etc/._cfg0000_ponte-prova.conf
if [ ! -L /etc/portage ]; then
  mkdir -p /.gentoo/etc
  profile=$(readlink -f /etc/portage/make.profile)
  mv /etc/portage /.gentoo/etc/portage
  ln -sfn "$profile" /.gentoo/etc/portage/make.profile
  ln -s /.gentoo/etc/portage /etc/portage
fi
echo vecchio > /etc/portage/ponte-prova
echo nuovo > /etc/portage/._cfg0000_ponte-prova

where=$(curl -s -o /dev/null -w '%{redirect_url}' -X POST "$B/shell/run" \
  -H "Origin: $B" -d program=etc-update)
echo "redirect=$where"
sleep 5
job=$(curl -sf "$B/api/v1/jobs" | grep -o '"id":"[^"]*"' | cut -d'"' -f4 | sort | tail -1)
curl -s "$B/api/v1/jobs/$job"
echo
curl -s "$B/api/v1/jobs/$job/log"
echo
