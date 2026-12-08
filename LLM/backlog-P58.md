# P58 — Diagnosi leggibile degli errori remoti

Status: OPEN.

Prima versione sul testo (`portuale-remote: <stage> <rc>`, `>>> Remote summary`), poi passaggio agli eventi `remote_*` di portuale #1027 senza cambiare i messaggi.

- Una tabella unica codice → messaggio → rimedio, tradotta con `t()`.
- Test con log di esempio presi da run veri.
