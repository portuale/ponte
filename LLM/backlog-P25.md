# P25 — Badge «Aggiornabile»: keyword e unmask per pacchetto

Status: DONE 2026-12-04 (branch main). Residui in P28 (`LLM/backlog-P28.md`).

## Cosa manca

P12 calcola l'upgrade per slot con le keyword globali dell'host (`ARCH`,
`~ARCH` se in `ACCEPT_KEYWORDS`) e il campo `masked` di eix. Non considera:

- `package.accept_keywords` per singolo atomo (una versione `~arch` accettata
  solo per un pacchetto resta ignorata se l'host e' stabile);
- `package.unmask` e maschere di profilo non riflesse da `masked`;
- il piano di aggiornamento (dipendenze, blocker), quindi un pacchetto puo'
  risultare «Aggiornabile» pur non entrando in un `emerge -uDN @world`.

## Possibile direzione

- Leggere `package.accept_keywords` (gia' letto da P10) e applicarlo per atomo
  in `slot_upgrades`;
- marcare in piu' i pacchetti del piano solo se la cache del piano e' fresca
  (nessun calcolo nuovo da Scopri).
