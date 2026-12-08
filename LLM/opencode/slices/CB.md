# CB — Chiusura P55 e nota su P54

Tipo: F
Piano: `LLM/plans/2026-12-08-client-remoti-opencode.md` (§1 regole, §3 ciclo). Contesto: `LLM/opencode/context.md`.

Tocca: `docs/backlog.md`, `LLM/backlog-P55.md`, `LLM/backlog-P54.md`, `docs/architecture.md`.

1. `docs/backlog.md`: P55 → `**DONE <data> (commit <hash di HEAD>; era: OPEN …)**`, una riga, formato delle altre voci chiuse. P54 resta BLOCCATA: non cambiare lo stato né il motivo.
2. `LLM/backlog-P55.md`: `Status: DONE.` e come si comporta oggi il riavvio di ponte con un lotto (leggi `src/batches.rs`: stato «interrotto»), perché il proprietario deve confermare «Riprendi gli host rimasti».
3. `LLM/backlog-P54.md`: in fondo una riga «costruttore dell'argv (`src/remote.rs`) e `Job.target_host` fatti con P55; resta l'interfaccia «Installa su…» e la prova con agent vero, bloccate da portuale #1022». Lo `Status:` resta `BLOCCATA (portuale #1022).`
4. `docs/architecture.md`: due righe sui lotti nella sezione «Client remoti».
5. `python3 -I LLM/tools/backlog_check.py` deve uscire 0.
