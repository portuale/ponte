# P32 — Cache: residui di P29

Status: open

## Cosa manca

- Fuori cache restano gli altri `cli::run_read`: `tools.rs` (applet con
  argomenti liberi, poche ripetizioni), `logs.rs` (dipendono da `emerge.log`,
  elog e build log, che il fingerprint del watcher non osserva: la cache
  servirebbe dati vecchi), `effective_uses` (`sestante equery uses`),
  `host_accept`, `catalog.rs` (righe 208 e 343) e `api::news`. Per portarli
  dentro serve prima estendere il fingerprint ai file da cui dipendono.
- Le API eix (`detail`, `search`, `installed`) ora usano la cache: dopo una
  modifica esterna a ponte (emerge lanciato a mano) il watcher la vede entro
  il suo poll di 2 s, quindi una chiamata in quella finestra puo' ricevere il
  valore precedente; le modifiche fatte dai job di ponte invalidano subito.
  Se non va bene, tornare a `cli::run_read` costa ~0,26 s per chiamata.
- La ricerca per testo libero (`search`) occupa uno slot per ogni `q` diversa:
  il tetto resta 64 slot e l'espulsione toglie il piu' inattivo, ma il
  namespace `search` non e' fra gli economici (nessun tetto proprio).
