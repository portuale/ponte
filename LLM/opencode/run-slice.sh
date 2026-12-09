#!/usr/bin/env bash
# Driver del ciclo di una fetta (piano: LLM/plans/2026-12-08-client-remoti-opencode.md, §3).
#   uso: LLM/opencode/run-slice.sh <fetta> <M|F>
#   M = implementa muse, rivede deepseek flash;  F = implementa deepseek flash, rivede muse.
# Va lanciato da un ramo diverso da main (es. opencode/onda-a) con l'albero pulito.
# Flag di opencode 2.4.4: --agent, --model, --auto.
# Anti-loop (piano 2026-12-09, §3.3): ogni `opencode run` è sorvegliato da loopcheck.py (righe di
# strumento ripetute), da un limite di stallo (uscita ferma) e da un limite di tempo; un giro che
# non cambia l'albero, o due loop di fila, fermano la fetta con un codice proprio.
# Uscite: 0 ok, 1 giri finiti, 2 uso, 3 gate uguale due volte, 4 NEEDS_CONTEXT/BLOCKED,
#         5 loop o stallo due volte, 6 giro senza modifiche, 7 stessa revisione due volte, 8 tempo totale.
set -u
SLICE=${1:?fetta (es. S05)}; KIND=${2:?M o F}
MUSE=opencode-go/muse-spark-1.3-contributor
FLASH=opencode-go/deepseek-v4.1-flash
case $KIND in
  M) IM=$MUSE;  RM=$FLASH; export GATE_SKIP_I18N=${GATE_SKIP_I18N:-1} ;;  # piano 2026-12-09: lanciare con GATE_SKIP_I18N=0 (le fette M fanno il catalogo da sole)
  F) IM=$FLASH; RM=$MUSE ;;
  *) echo "tipo: M o F"; exit 2 ;;
esac
IA=ponte-impl; RA=ponte-ro
MAXGIRI=4
RUN_MAX=${RUN_MAX:-1800}      # secondi massimi di un singolo `opencode run`
STALL_MAX=${STALL_MAX:-600}   # secondi senza una riga nuova di uscita
SLICE_MAX=${SLICE_MAX:-7200}  # secondi massimi dell'intera fetta
POLL=${POLL:-15}
START=$SECONDS
LOOPWHY=""

cd "$(dirname "$0")/../.." || exit 2
SF=LLM/opencode/slices/$SLICE.md
[ -f "$SF" ] || { echo "manca $SF"; exit 2; }
BR=$(git branch --show-current)
[ "$BR" = main ] && { echo "sei su main: crea il ramo dell'onda (git switch -c opencode/onda-x)"; exit 2; }
[ -z "$(git status --porcelain)" ] || { echo "albero non pulito: committa o scarta prima"; exit 2; }

# File consentiti: i percorsi tra apici inversi nella riga «Tocca:» della fetta, più quelli sempre ammessi.
ALLOWED=$(sed -n 's/^Tocca: *//p' "$SF" | grep -o '`[^`]*`' | tr -d '`' | grep -E '^[A-Za-z0-9_./-]+$' | grep -E '/|\.[a-z]+$')
# run_oc <uscita> <argomenti di opencode run>: lo lancia in un gruppo suo e lo sorveglia.
# Ritorno: il codice di opencode, oppure 124 (tempo), 125 (loop, motivo in $LOOPWHY), 126 (stallo).
stop_group() {  # SIGTERM al gruppo di opencode; SIGKILL solo se dopo 30 s è ancora vivo (non è un job di ponte)
  kill -TERM -- "-$1" 2>/dev/null
  for _ in $(seq 1 30); do kill -0 "$1" 2>/dev/null || break; sleep 1; done
  kill -0 "$1" 2>/dev/null && kill -KILL -- "-$1" 2>/dev/null
  wait "$1" 2>/dev/null
}
run_oc() {
  local out=$1; shift
  : > "$out"
  setsid opencode run --auto "$@" > "$out" 2>&1 &
  local pid=$! t0=$SECONDS lastsz=-1 lastchg=$SECONDS sz
  while kill -0 "$pid" 2>/dev/null; do
    sleep "$POLL"
    sz=$(stat -c %s "$out" 2>/dev/null || echo 0)
    if [ "$sz" != "$lastsz" ]; then lastsz=$sz; lastchg=$SECONDS; fi
    if ! LOOPWHY=$(python3 -I LLM/opencode/loopcheck.py "$out"); then stop_group "$pid"; return 125; fi
    [ $((SECONDS - lastchg)) -ge "$STALL_MAX" ] && { LOOPWHY="nessuna riga nuova da ${STALL_MAX}s"; stop_group "$pid"; return 126; }
    [ $((SECONDS - t0)) -ge "$RUN_MAX" ] && { LOOPWHY="oltre ${RUN_MAX}s"; stop_group "$pid"; return 124; }
  done
  wait "$pid"
}
# stato dell'albero: cambia se e solo se un file (tracciato o nuovo) cambia
tree_hash() { { git diff HEAD; git status --porcelain -uall | sed 's/^...//' | while read -r f; do [ -f "$f" ] && md5sum "$f"; done; } | md5sum; }

W=/tmp/opencode/$SLICE; mkdir -p "$W"; rm -f "$W"/*
prev_hash=""; prev_tree=""; prev_rev=""; feedback=""; loops=0

for giro in $(seq 1 $MAXGIRI); do
  [ $((SECONDS - START)) -ge "$SLICE_MAX" ] && { echo "STOP: $SLICE oltre ${SLICE_MAX}s in totale ($W)"; exit 8; }
  P="Leggi LLM/opencode/context.md e poi la fetta $SF. Esegui la fetta."
  [ -n "$feedback" ] && P="$P

GIRO $giro: il giro precedente non è passato. Correggi SOLO questo:
$feedback"
  echo "== $SLICE giro $giro: implementazione ($IM)"
  run_oc "$W/impl$giro.txt" --agent $IA --model "$IM" "$P"; rc=$?
  if [ $rc -ge 124 ] && [ $rc -le 126 ]; then
    loops=$((loops + 1))
    [ $loops -ge 2 ] && { echo "STOP: $SLICE: loop/stallo due volte (ultimo: $LOOPWHY; $W)"; exit 5; }
    echo "!! giro $giro interrotto: $LOOPWHY"
    feedback="Il giro precedente è stato INTERROTTO perché eri in un ciclo ($LOOPWHY). Non ripetere lo stesso comando o la stessa lettura: guarda l'uscita, cambia approccio, oppure rispondi BLOCKED con il motivo."
    continue
  fi
  loops=0
  tail -1 "$W/impl$giro.txt" | grep -qE '^(NEEDS_CONTEXT|BLOCKED)' && { echo "STOP: $(tail -1 "$W/impl$giro.txt")"; exit 4; }

  tree=$(tree_hash)
  [ "$giro" -gt 1 ] && [ "$tree" = "$prev_tree" ] && { echo "STOP: giro $giro senza modifiche rispetto al precedente ($W)"; exit 6; }
  prev_tree=$tree

  echo "== gate"
  timeout 1800 bash LLM/tools/gate.sh > "$W/gate$giro.txt" 2>&1; g=$?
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
  run_oc "$W/rev$giro.txt" --agent $RA --model "$RM" "Rivedi la fetta $SF. Leggi prima LLM/opencode/context.md. Questo è il diff (già in staging, i file nuovi inclusi):

$DIFF"; rc=$?
  if [ $rc -ge 124 ] && [ $rc -le 126 ]; then
    loops=$((loops + 1))
    [ $loops -ge 2 ] && { echo "STOP: $SLICE: loop/stallo due volte (ultimo, revisore: $LOOPWHY; $W)"; exit 5; }
    echo "!! revisione $giro interrotta: $LOOPWHY"; git reset -q; prev_tree=""
    feedback="La revisione è stata interrotta ($LOOPWHY). Riconsegna lo stesso lavoro: non cambiare nulla se il gate è verde."
    continue
  fi
  loops=0
  rh=$(tail -30 "$W/rev$giro.txt" | md5sum)
  [ "$rh" = "$prev_rev" ] && { echo "STOP: stessa revisione due volte, nessun progresso ($W)"; git reset -q; exit 7; }
  prev_rev=$rh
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
