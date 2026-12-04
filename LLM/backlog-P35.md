# P35 — Cache: residui di P32

Status: open

## Cosa manca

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
