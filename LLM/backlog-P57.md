# P57 — Ledger di provenienza di un client

Status: DONE.

Dipende da portuale #1023 solo per il numero di righe: la pagina funziona già con 10.

- Il file del ledger lo legge ponte direttamente (stesso host o stesso volume); `PONTE_PKGDIR` indica la directory.
- Righe in formato `<timestamp> <repo> <commit> <cpv>…`, nessun parser nuovo da versionare.
- Se il file non è leggibile: messaggio, non errore.

## S21 (2026-12-09)
- fatto (commit 0c41570c7fd7c016c1e147fd94b9b90729b7320e9441e95365de9d0dd4f2dcd2, T01–T02): solo lato server, `src/ledger.rs` e la sezione di sola lettura in `/clients/{nome}` (ultime 50 righe, `<PKGDIR>/remote-ledger/<hostname>`, `PONTE_PKGDIR`).
- il ledger del lato client via ssh e il confronto in un job fallito per `--remote-require-ledger-match` passano a P63.
