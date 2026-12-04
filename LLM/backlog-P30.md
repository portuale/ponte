# P30 — Configurazione: residui di P27

Status: DONE 2026-12-04 (branch main; era: OPEN). Residui in P33.

## Cosa manca

- Il watcher (`cache::config_roots`) osserva `make.conf` (file o directory),
  il symlink `make.profile` (`symlink_metadata`, quindi il cambio di target) e
  i `package.*`, ma non i file `source`-ati da make.conf (l'elenco cambia con
  il contenuto, andrebbe ricalcolato a ogni giro) né il contenuto della
  directory del profilo (`make.defaults`, `parent`, `package.use`...) né la
  catena dei `parent`. Modificare quei file non invalida `make-conf-env`.
- `source` con espansioni shell (`$VAR`, backtick) e i percorsi calcolati non
  sono seguiti; i file sorgenti sono letti con i permessi di ponte.
  Il percorso relativo e' risolto rispetto alla directory del file che lo
  include, non al cwd della shell.
- L'elenco profili viene da `profiles.desc` (repo del profilo attivo piu'
  `PONTE_PROFILE_REPOS`, default `/var/db/repos/gentoo`): nessun filtro per
  arch (~500 righe in un `<details>` chiuso), nessun `eselect profile list`
  perche' ne' `portuale` ne' `sestante` hanno un applet `eselect`; un profilo
  attivo non elencato compare in testa come «non elencato». Nessun cambio di
  profilo (richiede portuale-agent).
- I token incrementali sono confrontati per uguaglianza esatta con quelli
  assegnati in make.conf: un `-flag` di make.conf che il profilo ha gia'
  rimosso non compare, `${USE}` e le espansioni non sono interpretate.

## Fatto

- Watcher: `cache::dynamic_config_roots` (richiamato a ogni poll tramite
  `ReadCache::spawn_watcher_dyn`) legge solo make.conf, segue i `source` con
  lo stesso parser della pagina (`api::read_make_conf`, 5 livelli, max 64
  percorsi, anche quelli non ancora esistenti) e aggiunge la catena del
  profilo (`profile::profile_chain_roots`: 24 directory, 256 percorsi, file
  e directory `package.*` di ogni directory, sotto-profili esclusi).
- `source`: solo `$VAR`/`${VAR}` con variabili assegnate prima (valori
  espansi a loro volta, mai due volte) piu' `PORTAGE_CONFIGROOT` (default `/`)
  ed `EPREFIX` (default vuoto) dall'ambiente di ponte. Backtick, `$(...)`,
  `${A:-b}`, `\`, parametri posizionali, variabili non assegnate, `$` o
  caratteri di controllo nel risultato => riga ignorata con nota. Apici
  singoli: nessuna espansione. Il file deve essere regolare e <= 1 MiB (una
  FIFO bloccherebbe la lettura). I file sono letti con i permessi di ponte.
- Profili: filtro sull'arch del profilo attivo (o dell'host se non
  elencato); `?all=1` li mostra tutti; il profilo attivo resta sempre.
- Token: `-flag` di make.conf assente dal valore effettivo => token `inert`
  (barrato nella UI, `inert` nell'API); `${NAME}`/`$NAME` della stessa
  variabile non e' un token.

## Costo misurato

Giro di poll (stat dei root statici, host reale, 500 iterazioni, debug):
~220 us prima; ~320 us dopo (+~100 us per 24 percorsi dinamici: lettura di
make.conf, `read_dir` + `parent` di ogni directory del profilo). In release
~130 us -> ~195 us, ogni 2 s.
