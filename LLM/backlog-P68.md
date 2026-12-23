# P68 — `--keep-going` sui client rifiutato dall'agent

Status: DONE 2026-12-23.

Trovato il 2026-12-22 con `portuale_agent_proto::validate_argv`: `InvalidArg { token: "--keep-going", reason: "not allowed for this job" }`.

- `remote::install_argv` lo aggiunge quando richiesto: casella in `/clients` (spenta di default) e pagina di aggiornamento di un client (accesa di default).
- `mrg` lo supporta (`remote/plan.rs`); manca la riga in `MRG_OPTIONS`.
- Richiesta registrata in `portuale` come #1128 (2026-12-22), da fare insieme a #1119; non ancora committata là.
- Fatto qui quando si chiude: togliere l'eccezione dal test `every_remote_argv_passes_the_agent_allowlist`.
- 2026-12-23: #1128 in portuale `main` (`981eeaebc`); eccezione tolta. Non provato con un agent vero (P48).
- Lo stesso test ha trovato che da #1132 l'agent rifiuta `--remote-edb`: tolto il campo `edb` del client (un registro che lo contiene si carica ancora; il salvataggio successivo lo lascia cadere).
