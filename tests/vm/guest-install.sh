#!/bin/bash
# Dentro la VM, come root: installazione pulita di ponte come dal README,
# con l'agent di sistema (P67).
#   guest-install.sh <percorso di build di portuale>
set -euo pipefail
REPO=${1:?percorso di build di portuale}
S=/root/stage

install -m 755 "$S/bin/portuale" "$S/bin/portuale-agent" "$S/bin/sestante" /usr/bin/
install -m 755 "$S/bin/ponte-daemon" /usr/sbin/
# portuale risolve bin/ e 3rdparty/ dal percorso in cui è stato compilato.
mkdir -p "$REPO"
cp -a "$S/portuale/." "$REPO/"
chmod -R a+rX "$REPO"

install -m 644 "$S/units/ponte.sysusers" /usr/lib/sysusers.d/ponte.conf
systemd-sysusers
cp "$S"/units/portuale-agent.service "$S"/units/portuale-agent.socket \
  "$S"/units/ponte.service /etc/systemd/system/
systemctl daemon-reload
systemctl enable --now portuale-agent.socket ponte.service
sleep 3
systemctl --no-pager --failed
systemctl is-active portuale-agent.socket ponte.service
id ponte
stat -c '%A %U:%G %n' /run/portuale/agent.sock
ps -o user,cmd -p "$(systemctl show -p MainPID --value ponte.service)"
