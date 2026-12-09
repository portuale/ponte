# P63 — Ledger del lato client

Status: open.

Il ledger lato server è in P57 (fatto); qui manca la lettura di quello del client via ssh e il confronto.

- Sezione in `/clients/{nome}` con le ultime righe del ledger del client, lette via ssh e messe in cache con la stessa regola delle altre letture.
- Le due righe a confronto (server e client) in un job fallito per `--remote-require-ledger-match`.
- `--remote-require-ledger-match` è già nel registro dei client (P52).
