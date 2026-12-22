# P66 — Diagnosi remota dagli eventi `remote_*`

Status: done.

Residuo di P58. Portuale #1027 (chiusa 2026-12-09, `5445f099`) emette sul canale eventi `remote_preflight`, `remote_unit`, `remote_summary`, `remote_error`.

- `src/remote_diag.rs` oggi riconosce solo il testo del log: aggiungere gli eventi, con il testo come ripiego per i job senza eventi.
- Stessi messaggi e rimedi.
- Verifica di un client (P53): usare `remote_preflight` al posto della lettura del testo.

## Fatto (2026-12-22)

- `RemoteReport` in `src/remote_diag.rs`; `diagnose_run` usa il `reason` esplicito, poi il controllo `root-writable`, poi il testo, poi `failed > 0` del riepilogo.
- `client_check::preflight_outcome` legge gli eventi.
- `src/agent/job.rs` aspetta (max 1 s) lo stato finale prima di chiudere l'ascolto: il canale non ha replay e gli ultimi eventi andavano persi.
- `check_argv` ora passa `--getbinpkgonly`: senza, l'agent rifiutava ogni verifica («needs --getbinpkgonly»). Test contro l'allowlist vera.
- Provato senza root con agent e `mrg` veri, client su una porta chiusa: errore `unreachable` nel job e causa in pagina.
