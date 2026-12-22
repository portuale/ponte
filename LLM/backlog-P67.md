# P67 — Installazione non-root con agent

Status: open.

- `systemd/ponte.service`: `User=`/`Group=` non-root (gruppo `ponte` per il socket dell'agent), `PONTE_AGENT_SOCKET` configurato.
- Controllare quali percorsi restano da scrivere (`ReadWritePaths`: world e `/etc/portage` oggi) e quali funzioni di ponte li modificano direttamente.
- `README.md`: togliere «root axum daemon» e «read-only CLIs», descrivere l'agent.
- Autenticazione: la decisione resta in P48.
- Prova: installazione pulita, un job di scrittura dall'interfaccia.
