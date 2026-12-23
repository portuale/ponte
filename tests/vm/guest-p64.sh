#!/bin/bash
# Dentro la VM, dopo guest-client.sh: ledger letto dal client, anteprima di
# @world, depclean e rimozione sul client vero (P63, P64).
set -euo pipefail
B=http://127.0.0.1:8080

wait_job() {
  local job=$1 state
  for _ in $(seq 120); do
    state=$(curl -sf "$B/api/v1/jobs/$job")
    case $state in *'"status":"queued"'* | *'"status":"running"'*) sleep 2 ;; *) break ;; esac
  done
  echo "$state" | grep -o '"status":"[^"]*"\|"exit_code":[^,}]*' | tr '\n' ' '
  echo
  curl -s "$B/api/v1/jobs/$job/log" | tail -c 1500
  echo
}
# POST di un modulo; stampa l'id del job dal Location.
start() {
  curl -s -o /dev/null -D - -X POST "$B$1" -H "Origin: $B" --data "$2" |
    tr -d '\r' | sed -n 's/^location: .*\(preview\|job\)=//p'
}

echo '--- ledger del client'
curl -s -o /dev/null "$B/clients/prova"
sleep 8
curl -s "$B/clients/prova" | sed -n '/id="client-ledger"/,/<\/section>/p' | grep -o 'porttest[^<"]*\|class="error"[^<]*<\?[^<]*\|vuoto[^<]*' || echo 'niente nella sezione'

echo '--- anteprima @world'
wait_job "$(start /updates 'opts=1&dest=prova&packages=%40world&preview=1')"

echo '--- anteprima depclean'
wait_job "$(start /clients/prova/remove 'action=depclean&atoms=')"

echo '--- anteprima rimozione'
job=$(start /clients/prova/remove 'action=unmerge&atoms=porttest%2Fphases')
wait_job "$job"
curl -s "$B/clients/prova/remove?preview=$job" | grep -o 'Rimuovi dal client ([0-9]*)'

echo '--- rimozione'
wait_job "$(start /clients/prova/remove/run "preview=$job")"

echo '--- installati dopo la rimozione'
curl -s -o /dev/null "$B/installed?client=prova"
sleep 8
curl -s "$B/installed?client=prova" | grep -c 'porttest/phases' || true
