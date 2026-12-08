# CA — Chiusura P52

Tipo: F
Piano: `LLM/plans/2026-12-08-client-remoti-opencode.md` (§1 regole, §3 ciclo). Contesto: `LLM/opencode/context.md`.

Tocca: `docs/backlog.md`, `LLM/backlog-P52.md`, `docs/architecture.md`.

1. `docs/backlog.md`: la riga di P52 diventa `**DONE <data di oggi> (commit <hash di HEAD>; era: OPEN …)**` nel formato delle altre voci chiuse (guarda P51), **su una sola riga**. Non toccare le altre voci.
2. `LLM/backlog-P52.md`: `Status: DONE.` e due righe: il registro sta in `PONTE_CLIENTS_FILE` (default `/var/lib/ponte/clients.json`, `StateDirectory=ponte` nell'unità) e che i comandi non partono da P52.
3. `docs/architecture.md`: nuova sezione «Client remoti» (5–10 righe): registro, validazione, nessuna chiave gestita, pagine `/clients`.
4. `python3 -I LLM/tools/backlog_check.py` deve uscire 0.
