#!/bin/bash
# Dentro la VM: pagine di lettura, Log e un job di scrittura dall'API (P67).
set -euo pipefail
B=http://127.0.0.1:8080
ATOM=${1:-porttest/phases}

for page in / /installed /discover /updates /queue /config /logs /tools /graph; do
  printf '%s %s\n' "$(curl -s -o /dev/null -w '%{http_code}' "$B$page")" "$page"
done

job=$(curl -sf -X POST "$B/api/v1/operations/install" \
  -H 'Content-Type: application/json' -d "{\"atom\":\"$ATOM\"}" |
  sed -n 's/.*"job_id":"\([^"]*\)".*/\1/p')
echo "job=$job"
for _ in $(seq 180); do
  state=$(curl -sf "$B/api/v1/jobs/$job")
  case $state in *'"status":"queued"'* | *'"status":"running"'*) sleep 2 ;; *) break ;; esac
done
echo "$state"
echo '--- log'
curl -s "$B/api/v1/jobs/$job/log" | tail -n 30
echo '--- vdb'
ls -d /var/db/pkg/"$ATOM"-* 2>/dev/null || echo "non installato"
