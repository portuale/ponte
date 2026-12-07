# P37 — dettagli e residui (P38-P41)

Status: DONE 2026-12-07 (branch main; era: OPEN).

Fatto: documenti allineati a portuale (`docs/architecture.md` §2, §3, §8, D4),
`rust-version = "1.98.1"`, `AgentClient` con le richieste nuove (`kill` escluso:
decisione del proprietario, nessun «Forza»), `AgentLink` e riga dell'agent
nella sidebar (`src/agent/link.rs`).

Note per P38:
- `subscribe_events` e le richieste normali non vanno mescolate sulla stessa
  connessione (gli `event` arrivano in qualunque momento): una connessione per
  la sottoscrizione, una per le chiamate.
- Dopo `JobEvent::Lagged` l'agent chiude la sottoscrizione: `list` e nuova
  `subscribe_events`.
- `AttachInput` risponde `Response::Input`, con `AttachData` in mezzo:
  `AgentClient::attach_input` restituisce l'output arrivato prima dell'ack.
- Il cambio profilo (P36) richiede che la allowlist dell'agent ammetta
  `eselect profile set` come programma esterno: da chiedere a portuale.
