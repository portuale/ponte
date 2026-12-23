# P70 — `--complete-graph` rifiutato dall'agent

Status: done.

`validate_argv("emerge", ["-uDN","--complete-graph","@world"])` → «not allowed for this job». Ponte lo ammette in `UPDATE_OPTS`.

- 2026-12-23: l'utente ha scelto di chiederlo; richiesta inviata alla sessione portuale.
- Il test `complete_graph_is_still_refused_by_the_agent` fallisce quando l'agent lo ammette: a quel punto chiudere la voce.

- 2026-12-23: in `main` di portuale (`ca396b3b7`, #1166); test aggiornato.
