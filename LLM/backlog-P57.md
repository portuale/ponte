# P57 — Ledger di provenienza di un client

Status: BLOCCATA (portuale #1023).

Dipende da portuale #1023 solo per il numero di righe: la pagina funziona già con 10.

- Il file del ledger lo legge ponte direttamente (stesso host o stesso volume); `PONTE_PKGDIR` indica la directory.
- Righe in formato `<timestamp> <repo> <commit> <cpv>…`, nessun parser nuovo da versionare.
- Se il file non è leggibile: messaggio, non errore.
