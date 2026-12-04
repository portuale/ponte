# P29 — Cache eager: residui di P26

Status: open

## Cosa manca

- `api::detail` (`GET /api/v1/packages/{cat}/{pkg}`), `api::search`,
  `api::installed` e gli altri `cli::run_read` (`tools.rs`, `logs.rs`,
  `effective_uses` con `sestante equery uses`, `host_accept`) non passano dalla
  cache: solo il pannello di Scopri e la pagina del pacchetto usano il
  namespace `exact`. Passare l'API a `lookup_fresh` e' facile ma cambia il
  conteggio delle esecuzioni nei test di `tests/read_api.rs`.
- Ogni pacchetto visitato occupa uno slot `exact` (e uno `preview`) su 64
  (`cache::MAX_SLOTS`). L'espulsione ora salta i pin e gli slot in calcolo e
  toglie quello inattivo da piu' tempo, ma gli slot `exact` visitati negli
  ultimi 10 min competono con gli altri per i 6 posti del ricalcolo eager
  (`PONTE_EAGER_MAX_SLOTS`): se pesa, dare un tetto per namespace o un tetto
  alla finestra per i namespace economici.
- Il `meta refresh` in `<noscript>` e' solo su `/discover`, `/installed` e
  `/packages/...`: `/updates` (piano) e `/config` (valori effettivi) hanno ancora
  solo il link «Ricarica».
- `/fragments/updates-rows` non e' incluso da nessuna pagina (solo chiamato
  direttamente): se resta cosi', valutare di rimuoverlo.
