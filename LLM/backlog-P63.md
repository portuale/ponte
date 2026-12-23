# P63 — Ledger del lato client

Status: bloccata.

Il ledger lato server è in P57 (fatto); qui manca la lettura di quello del client via ssh e il confronto.

- Sezione in `/clients/{nome}` con le ultime righe del ledger del client, lette via ssh e messe in cache con la stessa regola delle altre letture.
- Le due righe a confronto (server e client) in un job fallito per `--remote-require-ledger-match`.
- `--remote-require-ledger-match` è già nel registro dei client (P52).

## 2026-12-23

- Deciso dall'utente: la lettura passa da un comando di portuale, non da ssh lanciato da ponte.
- Approvato come portuale #1169: `mrg --remote-hostname <h> --remote-list-ledger`, un array JSON di `{ts, repo, commit, cpv}` (vuoto se il file manca), ammesso nella classe `mrg` dell'agent. Parte dopo #1167.
- Fatto: la diagnosi «ledger non coincide» mostra le righe di client e server prese dal log (`src/remote_diag.rs`).
