# P32 — Cache: residui di P29

Status: DONE 2026-12-04 (branch main; era: open). Residui in P35.

## Fatto

- Namespace `search` economico: `cache::CHEAP_NAMESPACES` = `exact`,
  `preview`, `search`, `uses`. Stessa quota eager (`PONTE_EAGER_CHEAP_SLOTS`)
  e stessa espulsione (oltre `MAX_CHEAP_SLOTS` la vittima e' solo fra loro).
  Test `search_and_uses_are_cheap_namespaces`,
  `search_burst_evicts_older_searches_not_other_namespaces`; i test
  esistenti di quota ed espulsione usano ora `plan`/`installed` come
  controparte non economica.
- `host_accept` (`portageq envvar ARCH|ACCEPT_KEYWORDS`): dipende solo da
  make.conf e profilo, gia' nel fingerprint (`config_roots`,
  `dynamic_config_roots`). Passa da `lookup_fresh` (namespace `hostenv`).
  Prima era un `OnceLock` per processo, mai invalidato: ora segue le modifiche
  a make.conf/profilo entro il poll di 2 s. Un `portageq` fallito non e'
  riusato (si riprova alla chiamata dopo; prima il ripiego era fisso).
- `effective_uses` (`sestante equery uses <cp>`, namespace `uses`): dipende
  da VDB (`/var/db/pkg`, profondita' 1), `/etc/portage`, make.conf, profilo,
  cache eix e timestamp sync: tutti osservati. Per pacchetto, quindi economico.
- `api::news` (`eselect news list new`, namespace `news`, ora prende lo
  `AppState`): dipende dai file di stato di eselect
  (`/var/lib/gentoo/news/news-*.{read,unread,skip}`), non osservati. Aggiunta
  la radice `PONTE_NEWS_DIR` (default `/var/lib/gentoo/news`, profondita' 1)
  a `cache::watch_roots`; le news nuove arrivano con un sync, che aggiorna
  anche `timestamp.chk` (gia' osservato) e l'`unread` di portage.
- Test `uses_host_keywords_and_news_are_cached_until_invalidated` e
  `news_state_dir_is_watched` in `tests/read_api.rs` (conteggio esecuzioni
  degli stub: 1 `equery uses`, 2 `portageq envvar`, 1 `eselect news` su tre
  giri; poi 2, 4, 2 dopo `invalidate`).

## Misure (host portuale, sestante/eselect/portageq reali)

- `eselect news list new` 0,55 s, `portageq envvar ARCH` 0,38 s,
  `portageq envvar ACCEPT_KEYWORDS` 0,39 s: erano spesi a ogni pagina con
  banner news (le news) e, per `portageq`, una volta per processo.
- Giro di poll del watcher (tutte le radici + dinamiche): 0,95 ms (build
  release); la radice news da sola 15 us. Costo trascurabile.
