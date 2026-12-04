# P26 — Cache eager: residui di P23

Status: DONE 2026-12-04 (branch main; era: open). Residui in P29.

## Cosa manca

P23 ha reso eager il ricalcolo (`cache::EagerConfig`, `AppState::start_eager`)
e ha aggiunto il frammento «Calcolo in corso» (`templates/read_pending.html`).
Restano fuori:

- `/packages/<cat>/<pkg>` (`catalog::package_page`) chiama ancora
  `pretend_preview` con `lookup_fresh`: attende il risultato senza segnali.
  Va reso come il pannello di dettaglio (`pretend_preview_ready`), ma la pagina
  intera non ha un `#detail` da sostituire: serve un frammento solo per
  l'anteprima.
- Il dettaglio usa `cli::run_read` (`eix --exact`) e `load_versions` pure:
  non passano dalla cache, quindi niente progresso ne' ricalcolo eager.
- `EagerConfig::default()` (quiete 2 s, poll 5 s, finestra 10 min, 6 slot,
  2 in parallelo) e' fisso: se serve, leggere variabili `PONTE_EAGER_*`.
- Il fallback senza JS del frammento e' un link «Ricarica» in `<noscript>`;
  nessun `meta refresh`.
- `/fragments/updates-rows` (`render_updates_rows`) usa ancora `lookup_fresh`.

## Misure di P23 (portuale reale, `emerge -puDN @world`)

- Cache fredda: 17,8 s, 21,2 s e 27,2 s in tre avvii.
- Cache calda: `/api/v1/updates` 0,04-0,06 s; `/updates` 0,20-0,26 s (1,6 MB).
- Dopo `touch` del world: ricalcolo eager visibile (obsoleto + progresso)
  dopo ~5 s; fresco dopo ~22 s totali; visita a 25 s: 0,06 s. Con
  `PONTE_EAGER_REFRESH=0` la visita a 25 s attende ancora 29,6 s.
