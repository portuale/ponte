# P67 — Installazione non-root con agent

Status: done.

- `systemd/ponte.service`: `User=`/`Group=` non-root (gruppo `ponte` per il socket dell'agent), `PONTE_AGENT_SOCKET` configurato.
- Controllare quali percorsi restano da scrivere (`ReadWritePaths`: world e `/etc/portage` oggi) e quali funzioni di ponte li modificano direttamente.
- `README.md`: togliere «root axum daemon» e «read-only CLIs», descrivere l'agent.
- Autenticazione: la decisione resta in P48.
- Prova: installazione pulita, un job di scrittura dall'interfaccia.

## Fatto (2026-12-22)

- Unit non-root (`ponte:ponte`, gruppo supplementare `portage`), `systemd/ponte.sysusers`, socket dell'agent, `PONTE_PORTUALE_BIN=/usr/bin/portuale` (il vecchio `/usr/lib/portuale/portuale` sarebbe stato rifiutato dall'agent), nessun `ReadWritePaths`: ponte scrive solo job e stato.
- README aggiornato; test `tests/systemd_unit.rs`.
- Provato senza root: ponte e un agent vero avviati come utente, `EPREFIX=/Portuale`; un'installazione di un atomo inesistente arriva all'agent, è accettata dalla allowlist e il job riporta log («superuser access is required») ed exit 1.

## Prova come root (2026-12-23)

- VM usa e getta dall'immagine del banco di pmtest, con `tests/vm/` (portuale `981eeaebc`, ponte `main`).
- `systemd-sysusers`, unit di agent e ponte, `ponte` che gira come `ponte`, socket `root:ponte` 0660; `porttest/phases` installato con `POST /api/v1/operations/install`, job `done`, log leggibile.
- Trovato e corretto: `elogv` e `qlop` escono con 1 quando non c'è nulla da elencare, e le schede di `/logs` lo mostravano come errore.
