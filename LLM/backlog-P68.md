# P68 — `--keep-going` sui client rifiutato dall'agent

Status: open.

Trovato il 2026-12-22 con `portuale_agent_proto::validate_argv`: `InvalidArg { token: "--keep-going", reason: "not allowed for this job" }`.

- `remote::install_argv` lo aggiunge quando richiesto: casella in `/clients` (spenta di default) e pagina di aggiornamento di un client (accesa di default).
- `mrg` lo supporta (`remote/plan.rs`); manca la riga in `MRG_OPTIONS`.
- Scelta: chiedere la riga a portuale (consigliato) oppure non passarlo da ponte.
- Fatto qui quando si chiude: togliere l'eccezione dal test `every_remote_argv_passes_the_agent_allowlist`.
