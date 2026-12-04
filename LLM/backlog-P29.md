# P29 — Cache eager: residui di P26

Status: DONE 2026-12-04 (branch main; era: open). Residui in P32.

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

## Fatto

- `EagerConfig::cheap_slots` (`PONTE_EAGER_CHEAP_SLOTS`, default 2): nel giro
  eager `exact` e `preview` (`cache::CHEAP_NAMESPACES`) occupano al massimo
  quei posti; il resto va a piano, Installati, ricerca. Test
  `cheap_namespaces_have_an_eager_quota`.
- `evict_idle`: se gli slot economici superano `MAX_CHEAP_SLOTS` (48 di 64)
  la vittima e' scelta solo fra loro; test
  `eviction_takes_cheap_slots_first_once_they_exceed_their_share`.
  `pinned_and_recent_slots_survive_slot_pressure` ora verifica che lo slot di
  un altro namespace sopravviva alla raffica di dettagli.
- `meta refresh` su `/updates` (pending o obsoleto; `?refresh=1` non viene
  riportato nell'URL, sennò ogni ricarica forzerebbe il ricalcolo) e su
  `/config` (blocco valori effettivi in calcolo); solo sui GET, mai dopo un
  POST. Test `updates_and_config_pages_get_a_bounded_noscript_refresh`.
- `/fragments/updates-rows`: grep su templates, static, README, openapi: nessuna
  pagina, htmx o JS lo usava (solo test e stub openapi). Rimossi route,
  funzione, template `updates_rows.html`, voce openapi e test collegati.
- `api::detail`, `api::search`, `api::installed` usano `lookup_fresh` con le
  stesse chiavi delle pagine (`exact`, `search`, `installed`). Misura (sestante
  reale, portuale): `eix --json --installed` 0,26-0,38 s, `eix --json vim`
  0,25-0,26 s; a valore fresco la ripetizione non lancia il processo. Test
  `eix_reads_of_the_api_are_cached_until_invalidated` (3 esecuzioni, poi
  zero, poi 3 dopo `invalidate`).
