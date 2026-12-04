# P35 — Cache: residui di P32

Status: DONE 2026-12-04 (branch main; era: open). Fatto: cache propria di `qlop` (Emerge) con validazione `stat`, notizie di tutti i repo nel watcher, decisioni definitive su `elogv` e `tools.rs`. Residui: nessuno.

## Cosa mancava (richiesta originale)

- `logs.rs` (`emerge.log`, elog, build log; due `cli::run_read`) resta fuori
  dalla cache: dipende da file che il fingerprint non osserva
  (`PONTE_LOG_DIR` cresce a ogni build, `emerge.log` a ogni comando) e
  osservarli (directory con migliaia di file, `emerge.log` che cambia di
  continuo) invaliderebbe tutta la cache a ogni build: la cache servirebbe
  dati vecchi oppure verrebbe svuotata di continuo. Una cache propria solo
  per i log, con fingerprint locale (mtime/dimensione del file letto), e'
  l'opzione da valutare.
- `tools.rs` (applet con argomenti liberi: ogni combinazione e' una chiave,
  poche ripetizioni, uscita spesso dipendente dallo stato del sistema) resta
  fuori: il tetto di 64 slot si riempirebbe di chiavi usate una volta.
- Notizie: il watcher vede lo stato `eselect news` e il timestamp del repo
  gentoo; le news di altri repo (overlay con `metadata/news`) arrivano alla
  cache solo dopo un cambio di quello stato. Se serve, aggiungere le radici
  `metadata/news` dei repo di `PONTE_PROFILE_REPOS`.

## Fatto

- Log, scheda Emerge (`sestante qlop`): `logs::LogCache` (campo
  `AppState::logs`), indipendente dal watcher globale (non osserva
  `PONTE_LOG_DIR`, non invalida ne' e' invalidata dalla cache globale).
  Chiave = argv + fingerprint del solo file che qlop legge,
  `$ROOT/var/log/emerge.log` (sestante: `--root`, altrimenti `ROOT`
  dell'ambiente, altrimenti `/`; ponte non passa `--root`): `stat` con
  seguito dei symlink (`/var/log/emerge.log` e' spesso un link): device,
  inode, size, mtime in ns. `stat` a ogni richiesta, quindi nessun dato piu'
  vecchio del file (anche una rotazione/sostituzione, cioe' altro inode, o una
  riscrittura a pari size con altro mtime invalida). Il fingerprint e' preso
  *prima* dell'esecuzione: se il file cambia durante il run, la richiesta
  dopo lo vede diverso e ricalcola. Tetto 16 slot (`LOG_CACHE_SLOTS`),
  espulsione LRU, un solo slot per argv. Non si mette in cache: `--running`
  (guarda anche `/proc`), uscita diversa da 0, errori di spawn/timeout, file
  non leggibile con `stat`. Nessuna variabile nuova.
- Notizie: `Repos::news_dirs()` (`profile_chain.rs`) = `<location>/metadata/news`
  dei repo di `repos.conf` (`PONTE_REPOS_CONF`) piu' `PONTE_PROFILE_REPOS`,
  senza doppioni, al massimo 32 (`MAX_NEWS_REPOS`); aggiunte da
  `cache::dynamic_config_roots` con profondita' 1 (ricalcolate a ogni giro:
  seguono un cambio di `repos.conf`; una directory non ancora esistente conta
  appena compare).
- Test: `log_cache_follows_the_file_never_serves_old_data`,
  `log_cache_is_bounded_lru_and_skips_failures` (`logs.rs`),
  `emerge_tab_caches_qlop_until_emerge_log_changes` (`tests/logs.rs`),
  `news_dirs_come_from_repos_conf_and_extra_repos_capped`,
  `watcher_sees_news_of_every_repo` (directory temporanee: directory news che
  compare, item in overlay, item in altro repo). I test del watcher che
  dipendevano da `sleep` fissi (`watcher_sees_sourced_files_and_the_profile_chain`,
  `watcher_follows_repo_colon_parents_through_repos_conf`) ora attendono con
  polling (`wait_gen_above`, fino a 10 s) la condizione, dopo un assestamento
  iniziale; le asserzioni sono le stesse. I test che impostano
  `PONTE_REPOS_CONF` sono serializzati da un mutex (`REPOS_ENV`).

## Decisioni definitive

- `elogv --json` (elenco elog): NON in cache. Sestante lo legge da
  `<PORTAGE_LOGDIR>/elog` ricavato dalla configurazione Portage (make.conf),
  non da `PONTE_LOG_DIR`: ponte non puo' sapere in modo affidabile quale
  albero osservare, e un fingerprint sulla directory sbagliata servirebbe dati
  vecchi. Anche con il percorso giusto servirebbe uno stat di tutto l'albero
  (host portuale: 305 voci in `/var/log/portage`, 7303 elementi sotto `elog/`,
  `find -printf` 19 ms) per risparmiare un comando da 0,12 s: costo di
  validazione pari a un sesto di quello da evitare, per un guadagno minimo.
- `tools.rs`: NON in cache, decisione definitiva. Argomenti liberi (atomi,
  percorsi, flag) = una chiave per richiesta con pochissime ripetizioni
  (riempirebbe i 64 slot con chiavi usate una volta); l'uscita dipende dallo
  stato del sistema in modi diversi per applet (`qcheck` i file su disco,
  `qfile` il filesystem, `revdep-rebuild` librerie e VDB, `qsize`, `eshowkw`
  i repo...) e non c'e' un insieme di file da osservare comune; per `qlop`
  vale la cache di sopra, per `elogv` la decisione di sopra. Non riaprire
  senza un caso d'uso misurato.
- Le notizie non mettono l'`unread` in cache per mtime dei file dentro gli
  item (`metadata/news/<item>/*.txt`): profondita' 1 vede item nuovi o
  rimossi (mtime della directory `news`), non la modifica di un file dentro un
  item gia' pubblicato (le news pubblicate non si riscrivono; il sync aggiorna
  comunque `timestamp.chk`, osservato).

## Misure (host portuale, build release, sestante reale)

- `sestante qlop --lastmerge` 0,11 s, `--average` 0,16-0,17 s su un
  `emerge.log` di 32 MB: costo evitato a ogni visita della scheda Emerge con
  file invariato; validazione = un `stat` (microsecondi).
- `sestante elogv --json` 0,12 s (1,3 s a freddo la prima volta).
- Giro di poll del watcher (fingerprint di radici statiche + dinamiche, 200
  giri): prima 0,23 ms, dopo 0,46 ms; le tre radici news (`/.gentoo/repos/buildovl`,
  `/.gentoo/repos/gentoo`, `/var/db/repos/gentoo`; le ultime due sono lo
  stesso albero visto per due percorsi, contate due volte) da sole 0,23 ms.
  `dynamic_config_roots` completo 0,31 ms. Trascurabile rispetto ai 2 s.
