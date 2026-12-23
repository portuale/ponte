# P63 — Ledger del lato client

Status: done.

Il ledger lato server è in P57 (fatto); qui manca la lettura di quello del client via ssh e il confronto.

- Sezione in `/clients/{nome}` con le ultime righe del ledger del client, lette via ssh e messe in cache con la stessa regola delle altre letture.
- Le due righe a confronto (server e client) in un job fallito per `--remote-require-ledger-match`.
- `--remote-require-ledger-match` è già nel registro dei client (P52).

## 2026-12-23

- Deciso dall'utente: la lettura passa da un comando di portuale, non da ssh lanciato da ponte.
- Approvato come portuale #1169: `mrg --remote-hostname <h> --remote-list-ledger`, un array JSON di `{ts, repo, commit, cpv}` (vuoto se il file manca), ammesso nella classe `mrg` dell'agent. Parte dopo #1167.
- Fatto: la diagnosi «ledger non coincide» mostra le righe di client e server prese dal log (`src/remote_diag.rs`).

2026-12-23: portuale #1169 committato su `backlog/open-1222` (`dea3c4fca`), non in main (attende il proprietario di portuale).

- `mrg --remote-hostname <h> --remote-list-ledger` (ammesso dall'agent): una riga JSON, dalla più vecchia: `[{"ts":1700000000,"repo":"gentoo","commit":"0a1b2c","cpv":"dev-libs/alpha-1.2"}]`. `ts` è un numero; `repo` può essere `__unknown__`, `commit` `unknown`.
- Ledger assente o vuoto: `[]`, uscita 0. Riga malformata: omessa e nominata su stderr, uscita 0. Ledger illeggibile o client irraggiungibile: uscita 1, nessun array. Nessuna riga di preflight. Uscita 2 con atomi, azioni, `--pretend` o altre opzioni di run.

2026-12-23: in main di portuale (`dba219841`). Fatta la sezione «Ledger sul client» in `/clients/{nome}` (`src/client_ledger.rs`, cache `<stato>/client-ledger`, TTL degli installati, ultime 50 righe; dopo un fallimento si rilegge solo a richiesta).
