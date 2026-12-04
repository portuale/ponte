# P27 — Configurazione: residui dei valori effettivi (P24)

Status: DONE 2026-12-04 (branch main; era: OPEN). Residui in P30.

## Cosa manca

- I valori effettivi (namespace cache `make-conf-env`) non sono legati al
  watcher: una modifica di `make.conf` o del symlink `make.profile` non li
  invalida, restano quelli calcolati fino al prossimo evento che invalida la
  cache (fine di un job, cambio del VDB). Aggiungere `make.conf` e
  `make.profile` alle `cache::watch_roots`.
- Se il calcolo non finisce entro `PLAN_WAIT` la scheda mostra solo una nota
  «in calcolo, ricarica»: manca il frammento con polling di P23
  (`read_pending.html`).
- L'origine è solo «make.conf» / «dal profilo/ambiente»: non distingue i
  file `source`-ati né i valori incrementali (USE, FEATURES) campo per campo.
- Nessun elenco dei profili disponibili (`eselect profile list`): solo il
  profilo attivo, in lettura.

## Costo misurato (P24)

`portuale portageq envvar -v` con 18 variabili: ~25 ms a freddo, poi dalla
cache ~0,5 ms. `portageq` esce con 1 se una variabile è vuota pur stampando
tutto: l'exit 1 con output valido è trattato come successo.
