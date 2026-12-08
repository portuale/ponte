# SZ1 — Controllo finale del backlog

Tipo: F
Piano: `LLM/plans/2026-12-08-client-remoti-opencode.md` (§1 regole, §3 ciclo). Contesto: `LLM/opencode/context.md`.

Tocca: `docs/backlog.md`, `LLM/backlog-P54.md`, `LLM/backlog-P53.md`, `LLM/backlog-P56.md`, `LLM/backlog-P57.md`, `LLM/backlog-P59.md`.

Controllo, non riscrittura: leggi `docs/backlog.md` e verifica che P52, P55, P58, P60 siano DONE; P56 OPEN con la nota; P53, P54, P57, P59 BLOCCATE ciascuna con il motivo; il contatore «ultimo usato» uguale a P61. Se qualcosa non torna, correggi **solo** quella riga/quel file e dillo. Se tutto torna, non modificare nulla: rispondi `DONE` senza cambiamenti (il driver non committa un albero senza modifiche: in tal caso fermati qui). `python3 -I LLM/tools/backlog_check.py` deve uscire 0.
