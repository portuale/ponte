#!/bin/bash
# Dentro la VM, dopo che il client è acceso: registra il client, lo verifica,
# ci installa un pacchetto binario e legge gli installati (P48).
#   guest-client.sh <porta del client sull'host>
set -euo pipefail
B=http://127.0.0.1:8080
PORT=${1:-2299}
ATOM=porttest/phases

[ -d /var/db/pkg/porttest ] || emerge_missing=1
[ -z "${emerge_missing:-}" ] || { echo "prima esegui guest-p67.sh" >&2; exit 2; }
/usr/bin/sestante quickpkg "$ATOM" 2>&1 | tail -2

curl -s -o /dev/null -w 'client %{http_code}\n' -X POST "$B/api/v1/clients" \
  -H 'Content-Type: application/json' \
  -d "{\"name\":\"prova\",\"host\":\"10.0.2.2\",\"port\":$PORT,\"user\":\"root\",\"key_file\":\"/root/.ssh/ponte-prova\",\"strict_host_key\":\"accept-new\"}"

wait_job() {
  local job=$1 state
  for _ in $(seq 120); do
    state=$(curl -sf "$B/api/v1/jobs/$job")
    case $state in *'"status":"queued"'* | *'"status":"running"'*) sleep 2 ;; *) break ;; esac
  done
  echo "$state" | cut -c1-700
  curl -s "$B/api/v1/jobs/$job/log" | tail -c 1500
  echo
}
last_job() { curl -sf "$B/api/v1/jobs" | grep -o '"id":"[^"]*"' | cut -d'"' -f4 | sort | tail -1; }

echo '--- verifica'
curl -s -o /dev/null -w '%{http_code}\n' -X POST "$B/clients/prova/check" -H "Origin: $B" -d ''
sleep 2
wait_job "$(last_job)"

echo '--- installa'
curl -s -X POST "$B/api/v1/batches" -H 'Content-Type: application/json' \
  -d "{\"clients\":[\"prova\"],\"atoms\":[\"$ATOM\"]}"
echo
sleep 2
wait_job "$(last_job)"

echo '--- installati'
curl -s -o /dev/null -w '%{http_code}\n' "$B/installed?client=prova"
sleep 8
curl -s "$B/installed?client=prova" | grep -o 'porttest[^<"]*' | sort -u | head
