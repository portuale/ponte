# P30 — Configurazione: residui di P27

Status: open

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
