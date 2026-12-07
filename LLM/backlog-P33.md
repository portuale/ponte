# P33 — Configurazione: residui di P30

Status: DONE 2026-12-04 (branch main; era: OPEN). Residuo in P36 (solo cambio profilo).

## Cosa manca

- Nessun cambio di profilo: `eselect` resta per sempre un'applicazione
  esterna (nessun applet in portuale/sestante), quindi l'agent dovrebbe
  ammettere `eselect profile set` come programma esterno, oppure portuale/
  sestante reimplementano solo il modulo `profile` di eselect (proposta del
  proprietario, 2026-12-07: niente lanciatore di plugin, niente altri moduli). Residuo P36 (non serve file dedicato).

## Fatto

- `src/profile_chain.rs`: `repos.conf` (file o directory, `PONTE_REPOS_CONF`,
  default `/etc/portage/repos.conf`, chiave `location` per sezione,
  `[DEFAULT]` ignorata, file <= 1 MiB, max 64 file) risolve i parent
  `repo:percorso` (percorso relativo a `<repo>/profiles`); fallback
  `PONTE_PROFILE_REPOS` con directory omonima, poi `/var/db/repos/<repo>`;
  nome repo con `/` o `..` rifiutato. Nessuna esecuzione.
- Watcher (`profile_chain_roots`): segue anche quei parent (stessi tetti: 24
  directory, 256 percorsi), osserva `repos.conf` e `/etc/portage/profile`
  (profilo utente accanto a `make.profile`).
- Ricostruzione del valore del profilo (`read_profile_vars`): `make.defaults`
  dalla catena in ordine portage (parent piu' lontani per primi, il parent
  prima del figlio), poi il profilo utente. Impilamento incrementale
  (`-*` azzera, `-x` rimuove) per `INCREMENTAL_VARS` (ora anche
  `ACCEPT_KEYWORDS`). Espande solo `$VAR`/`${VAR}` di variabili gia'
  assegnate nella catena (self-reference incrementale = valore impilato
  finora, variabile mai assegnata = vuota); backtick, `$(`, `\`, `${A:-b}`,
  variabili sconosciute => quella variabile e' non affidabile. `source`,
  righe non di assegnazione, apici non chiusi, file illeggibili o non
  regolari, cicli, parent non risolti, > 24 livelli => nessuna ricostruzione.
  Per `USE` si leggono anche `use.mask`/`use.force` (il mask batte il force).
- Validazione contro `portageq envvar` (verita'): il valore del profilo
  impilato con l'ultimo assegnamento di make.conf (`${USE}`/`$USE` come token
  intero sostituiti col valore del profilo, solo per l'analisi; altri `$` o
  self-reference con piu' assegnamenti => non affidabile) deve stare dentro
  il valore effettivo; per tutte le variabili tranne `USE` e `FEATURES`
  (token impliciti di Portage/make.globals) deve coincidere come insieme.
  Se diverge, comportamento precedente (inert senza nota).
- `-flag` di make.conf (con ricostruzione valida): il profilo lo abilita =>
  non inert, nota «il profilo abilita il flag: make.conf lo rimuove»; lo
  maschera (`use.mask`); lo aveva gia' rimosso; non lo aveva => inert con la
  rispettiva nota (tooltip in UI, `note` nell'API).
- Verificato sull'host: la ricostruzione concorda con `portageq` per le 8
  variabili incrementali (USE solo con `use.mask`/`use.force`).

## Limiti noti

- `package.use*`, `use.stable.*`, `make.globals` e le `USE_EXPAND` derivate
  non sono ricostruiti: per questo `USE`/`FEATURES` ammettono token in piu'
  nel valore effettivo.
- Il giro di poll rilegge `repos.conf` e segue tutta la catena: sull'host la
  catena ha 129 percorsi (prima 24: il parent `gentoo:` non era risolto).
  Giro completo (root statici + dinamici + fingerprint, 500 iterazioni):
  release ~226 us -> ~570-660 us, debug ~810 us -> ~970 us, ogni 2 s. La
  ricostruzione dei valori avviene a ogni render della pagina/API (poche
  letture di file), non nel poll.
