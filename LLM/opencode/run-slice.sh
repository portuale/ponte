#!/usr/bin/env bash
# Driver del ciclo di una fetta (piano: LLM/plans/2026-12-08-client-remoti-opencode.md, §3).
#   uso: LLM/opencode/run-slice.sh <fetta> <M|F>
#   M = implementa muse, rivede deepseek flash;  F = implementa deepseek flash, rivede muse.
# Va lanciato da un ramo diverso da main (es. opencode/onda-a) con l'albero pulito.
# Flag di opencode 2.4.4: --agent, --model, --auto.
set -u
SLICE=${1:?fetta (es. S05)}; KIND=${2:?M o F}
MUSE=opencode-go/muse-spark-1.3-contributor
FLASH=opencode-go/deepseek-v4.1-flash
case $KIND in
  M) IM=$MUSE;  RM=$FLASH; export GATE_SKIP_I18N=1 ;;
  F) IM=$FLASH; RM=$MUSE ;;
  *) echo "tipo: M o F"; exit 2 ;;
esac
IA=ponte-impl; RA=ponte-ro
OC=(timeout 1800 opencode run --auto)
MAXGIRI=4

cd "$(dirname "$0")/../.." || exit 2
SF=LLM/opencode/slices/$SLICE.md
[ -f "$SF" ] || { echo "manca $SF"; exit 2; }
BR=$(git branch --show-current)
[ "$BR" = main ] && { echo "sei su main: crea il ramo dell'onda (git switch -c opencode/onda-x)"; exit 2; }
[ -z "$(git status --porcelain)" ] || { echo "albero non pulito: committa o scarta prima"; exit 2; }

# File consentiti: i percorsi tra apici inversi nella riga «Tocca:» della fetta, più quelli sempre ammessi.
ALLOWED=$(sed -n 's/^Tocca: *//p' "$SF" | grep -o '`[^`]*`' | tr -d '`' | grep -E '^[A-Za-z0-9_./-]+$' | grep -E '/|\.[a-z]+$')
W=/tmp/opencode/$SLICE; mkdir -p "$W"; rm -f "$W"/*
prev_hash=""; feedback=""

for giro in $(seq 1 $MAXGIRI); do
  P="Leggi LLM/opencode/context.md e poi la fetta $SF. Esegui la fetta."
  [ -n "$feedback" ] && P="$P

GIRO $giro: il giro precedente non è passato. Correggi SOLO questo:
$feedback"
  echo "== $SLICE giro $giro: implementazione ($IM)"
  "${OC[@]}" --agent $IA --model "$IM" "$P" > "$W/impl$giro.txt" 2>&1
  tail -1 "$W/impl$giro.txt" | grep -qE '^(NEEDS_CONTEXT|BLOCKED)' && { echo "STOP: $(tail -1 "$W/impl$giro.txt")"; exit 4; }

  echo "== gate"
  bash LLM/tools/gate.sh > "$W/gate$giro.txt" 2>&1; g=$?
  if [ $g -ne 0 ]; then
    h=$(tail -80 "$W/gate$giro.txt" | md5sum)
    [ "$h" = "$prev_hash" ] && { echo "STOP: stesso errore del gate due volte, nessun progresso ($W)"; exit 3; }
    prev_hash=$h
    feedback="Il gate è fallito. Uscita:
$(tail -80 "$W/gate$giro.txt")"
    continue
  fi

  extra=$(git status --porcelain -uall | sed 's/^...//' | while read -r f; do
            echo "$ALLOWED" | grep -qxF "$f" && continue
            case $f in LLM/opencode/*|i18n/parts/*) continue;; esac
            echo "$f"; done)
  if [ -n "$extra" ]; then
    feedback="Hai toccato file fuori dall'elenco «Tocca» della fetta: $(echo $extra). Ripristinali (tracciati: git checkout -- <file>; nuovi: rm) oppure rispondi NEEDS_CONTEXT se servono davvero."
    continue
  fi

  echo "== revisione ($RM)"
  git add -A
  DIFF=$(git diff --cached | head -c 120000)
  "${OC[@]}" --agent $RA --model "$RM" "Rivedi la fetta $SF. Leggi prima LLM/opencode/context.md. Questo è il diff (già in staging, i file nuovi inclusi):

$DIFF" > "$W/rev$giro.txt" 2>&1
  cites=$(grep -oE '[A-Za-z0-9_./-]+\.(rs|html|md|json|sh|toml|ftl|js):[0-9]+' "$W/rev$giro.txt" | sort -u | wc -l)
  if tail -3 "$W/rev$giro.txt" | grep -q '^VERDETTO: PASS' && [ "$cites" -ge 5 ]; then
    TITLE=$(sed -n '1s/^# *//p' "$SF")
    git commit -q -m "$TITLE (opencode)

Fetta $SLICE, $giro giro/i. Implementata da $IM, rivista da $RM.

Co-Authored-By: $IM <noreply@opencode.ai>" && { echo "OK $SLICE ($giro giri)"; exit 0; }
  fi
  [ "$cites" -lt 5 ] && extra_note="
(La revisione conteneva solo $cites citazioni file:riga: ne servono almeno 5.)" || extra_note=""
  feedback="Il revisore ha risposto:
$(tail -60 "$W/rev$giro.txt")$extra_note"
  git reset -q   # toglie dallo staging: il prossimo giro riparte dai file nell'albero
done
echo "STOP: $SLICE non passa dopo $MAXGIRI giri; vedi $W"; exit 1
