# P28 — Badge «Aggiornabile»: residui di P25

Status: DONE 2026-12-04 (branch main). Residui in `LLM/backlog-P31.md`.

## Fatto

- Glob `*` in categoria e nome (`pkgrules::glob_match`); `foo-*` senza
  operatore e' un glob sul nome. Gli atomi con glob stanno nel bucket
  `wild`, quelli letterali restano indicizzati per `cat/pkg`.
- `::repo` limita la regola alle versioni con quel `repo` eix (repo vuoto
  = mai coperto). `[use]`: la riga e' scartata esplicitamente.
- `pkgrules::read_rule_lines`: directory lette ricorsivamente (4 livelli di
  sottodirectory sotto la radice, file regolari, ordine alfabetico con file e
  directory mescolati, esclusi nascosti, `~`, `.bak`). La scheda
  Configurazione (P10) usa ancora `read_package_lines_max` non ricorsivo.
- `package.env` (file o directory) + `env/<nome>`: solo `ACCEPT_KEYWORDS`,
  `$ACCEPT_KEYWORDS`/`${ACCEPT_KEYWORDS}` espanso con il valore dell'host,
  altre espansioni = assegnazione ignorata, nomi assoluti o con `..` rifiutati.
  Per i pacchetti coperti le parole si impilano sulle keyword dell'host
  (variabile incrementale, `-*` azzera), `package.accept_keywords` si
  applica sopra. Il watcher osserva
  anche `package.env` e la directory env.
- `cache::Computed::plan_index()` (OnceLock): l'indice si costruisce una volta
  per valore. Misura: piano reale 1,9 MB, `PlanIndex::from_stdout` 27 ms in
  release a ogni richiesta; ora ~0 (0,6 us in debug dopo la prima volta, test
  sintetico da 20000 voci 235 ms debug -> 0,6 us).

## Storico (prima di P28)

## Cosa manca

- Atomi non supportati e ignorati in silenzio: glob parziali nel nome
  (`dev-python/foo-*`), `::repo` e `[use]` sono scartati (la riga vale per
  qualunque repo/USE), `=cat/pkg-1.2*` usa il prefisso di stringa (come PMS).
- Non letti: `package.env`/`env/` che cambiano `ACCEPT_KEYWORDS` per pacchetto,
  `package.unmask`/`package.mask` del profilo (eix riporta solo il risultato in
  `masked`), `package.accept_keywords` dentro sottodirectory annidate.
- `-*` azzera anche le keyword stabili dell'host per quel pacchetto (come
  Portage); `~arch` implica anche `arch`. Non c'e' `ACCEPT_KEYWORDS` per
  atomo con `-arch` oltre al caso base.
- Il piano fresco e' solo quello di default (`emerge -puDN @world`, nessuna
  opzione o esclusione): con opzioni diverse in `/updates` il badge non lo
  usa. L'indice del piano (`pretend::PlanIndex`) viene ricostruito a ogni
  richiesta di ricerca/dettaglio parsando l'output in cache: un piccolo
  indice memorizzato accanto al valore della cache lo renderebbe gratis.
- I file delle regole sono riletti a ogni richiesta (~0,3 ms con 99+15
  righe); una cache per mtime serve solo se diventano molto grandi.

## Costo misurato (P25)

Su 2136 pacchetti installati (19510 in eix), release, dati reali:
`annotate` ~3,0 ms senza regole, ~4,6 ms con le 99 righe di
`package.accept_keywords` e 15 di `package.mask` di questo host; lettura e
parsing dei tre file ~0,3 ms.
