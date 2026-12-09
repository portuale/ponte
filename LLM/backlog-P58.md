# P58 — Diagnosi leggibile degli errori remoti

Status: DONE.

Solo testo; il passaggio agli eventi `remote_*` resta con portuale #1027.

Prima versione sul testo (`portuale-remote: <stage> <rc>`, `>>> Remote summary`), poi passaggio agli eventi `remote_*` di portuale #1027 senza cambiare i messaggi.

- Una tabella unica codice → messaggio → rimedio, tradotta con `t()`.
- Test con log di esempio presi da run veri.
- Host-key cambiata: portuale non la rileva (nessuna corrispondenza in `remote/*.rs`) e #1027 S0 deve decidere se leggere lo stderr di ssh o togliere il motivo. Fino ad allora ponte cerca il messaggio di ssh (`REMOTE HOST IDENTIFICATION HAS CHANGED`) nel log; se #1027 toglie il motivo, la ricerca nel log resta.
