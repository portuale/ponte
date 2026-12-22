# P70 — `--complete-graph` rifiutato dall'agent

Status: open.

`validate_argv("emerge", ["-uDN","--complete-graph","@world"])` → «not allowed for this job». Ponte lo ammette in `UPDATE_OPTS`.

- Chiedere la riga a portuale, oppure toglierlo da `UPDATE_OPTS`.
- Il test `complete_graph_is_still_refused_by_the_agent` fallisce quando l'agent lo ammette: a quel punto chiudere la voce.
