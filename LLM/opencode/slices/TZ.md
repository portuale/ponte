# TZ — Controllo finale del backlog

Tipo: F
Piano: `LLM/plans/2026-12-09-client-remoti-2-opencode.md` (§1 regole, §3 ciclo, §3.3 anti-loop). Contesto: `LLM/opencode/context.md`.

Tocca: `docs/backlog.md`, `LLM/backlog-P53.md`, `LLM/backlog-P54.md`, `LLM/backlog-P56.md`, `LLM/backlog-P57.md`, `LLM/backlog-P59.md`, `LLM/backlog-P62.md`, `LLM/backlog-P63.md`, `LLM/backlog-P64.md`, `LLM/backlog-P21.md`.
Controllo, non riscrittura: leggi `docs/backlog.md` e verifica che P53, P54, P56, P57, P59 siano DONE con data, commit e motivazione; P62 BLOCCATA, P63 e P64 OPEN; P21 ridotta; il contatore «ultimo usato» sia **P64**; ogni `LLM/backlog-P<n>.md` esista e abbia `Status:` coerente con la riga. Se qualcosa non torna, correggi **solo** quella riga/quel file e dillo. Se tutto torna, non modificare nulla: rispondi `DONE` senza cambiamenti (il driver non committa un albero senza modifiche). `python3 -I LLM/tools/backlog_check.py` deve uscire 0.
