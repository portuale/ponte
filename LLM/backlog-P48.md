# P48 — prove di ponte rimaste dopo P46

Status: OPEN.

Da fare:
- `etc-update` con una modifica pendente su un agent vero come root: stesso
  schema di `real_agent_dispatch_conf_applies_a_pending_update` (`attach`,
  prompt, tasto, file aggiornato, `._cfg` rimosso, job `Done`); serve un file di
  prova in una directory protetta (non `package.mask` vero senza consenso).
- Controllo in un browser vero (il proprietario guarda, io leggo l'HTML): seconda
  scheda del terminale in sola lettura (P45: smonta xterm, viewer, «Prendi il
  controllo»), viewer del log (P43) e schede Pacchetti/elog (P44) dopo la
  correzione dei margini.
- Client remoti (da P53 e P54): verifica e «Installa su…» con agent vero e client vero.
- Autenticazione di ponte: rimandata dal proprietario il 2026-12-07 («per il
  momento non serve»). Oggi i WebSocket e i moduli si difendono solo con
  `Origin == Host`; `docs/architecture.md` §1 dice «nessuna autenticazione».
  Opzioni: token in `PONTE_AUTH_TOKEN` per pagine, moduli e WebSocket;
  reverse proxy documentato; niente (ponte su `127.0.0.1`).
