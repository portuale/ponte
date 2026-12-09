# P59 — Installati per client

Status: DONE.

Dipende da portuale #1025. Se il vdb del client è `server:<path>` si può fare prima, leggendo l'albero come per l'host locale.

- Le azioni di gruppo su un client passano da P54/P55.
- La lettura via ssh può costare secondi: mai nel percorso della pagina senza cache.

## S21 (2026-12-09)
- fatto (commit 0c41570c7fd7c016c1e147fd94b9b90729b7320e9441e95365de9d0dd4f2dcd2, T30–T31): `/installed?client=…` legge `--remote-list-installed`, cache `<stato>/client-installed/<nome>.json` con TTL (`PONTE_CLIENT_INSTALLED_TTL`, default 1 h), stale-while-revalidate e ricerca per sottostringa sul `cpv`; la pagina locale resta identica.
- senza confronto col piano né azioni: passano a P64.
