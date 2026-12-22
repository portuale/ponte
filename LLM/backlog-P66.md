# P66 — Diagnosi remota dagli eventi `remote_*`

Status: open.

Residuo di P58. Portuale #1027 (chiusa 2026-12-09, `5445f099`) emette sul canale eventi `remote_preflight`, `remote_unit`, `remote_summary`, `remote_error`.

- `src/remote_diag.rs` oggi riconosce solo il testo del log: aggiungere gli eventi, con il testo come ripiego per i job senza eventi.
- Stessi messaggi e rimedi.
- Verifica di un client (P53): usare `remote_preflight` al posto della lettura del testo.
