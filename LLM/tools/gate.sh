#!/usr/bin/env bash
# Gate di ponte: esce 0 solo se tutto passa. Uscita breve: l'ultima parte di ogni errore.
set -u
cd "$(dirname "$0")/../.."
fail=0
step() { local name=$1; shift; echo "== $name"; if ! out=$("$@" 2>&1); then echo "$out" | tail -80; echo "!! FALLITO: $name"; fail=1; fi; }
step fmt      cargo fmt --check
step clippy   cargo clippy --offline --all-targets -- -D warnings
step test     cargo test --offline
step backlog  python3 -I LLM/tools/backlog_check.py
step i18n     python3 -I LLM/tools/i18n_keys.py
[ $fail -eq 0 ] && echo "GATE OK" || echo "GATE FALLITO"
exit $fail
