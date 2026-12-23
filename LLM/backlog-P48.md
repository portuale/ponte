# P48 — prove di ponte rimaste dopo P46

Status: bloccata.

Da fare:
- Controllo in un browser vero (il proprietario guarda, io leggo l'HTML): seconda
  scheda del terminale in sola lettura (P45: smonta xterm, viewer, «Prendi il
  controllo»), viewer del log (P43) e schede Pacchetti/elog (P44) dopo la
  correzione dei margini.
- Autenticazione di ponte: rimandata dal proprietario il 2026-12-07 («per il
  momento non serve»). Oggi i WebSocket e i moduli si difendono solo con
  `Origin == Host`; `docs/architecture.md` §1 dice «nessuna autenticazione».
  Opzioni: token in `PONTE_AUTH_TOKEN` per pagine, moduli e WebSocket;
  reverse proxy documentato; niente (ponte su `127.0.0.1`).

## Fatto il 2026-12-23 (VM, `tests/vm/`)

- `etc-update` dal Terminale con due aggiornamenti in sospeso: `sestante etc-update` non fa domande, elenca e basta; job `done`.
- Client vero (container `mrg-client`, via ssh): «Verifica» verde (6 controlli), lotto `porttest/phases` installato con riga nel ledger del client, pagina Installati del client con il pacchetto.
