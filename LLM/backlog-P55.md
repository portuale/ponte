# P55 — Lotti multi-host: un job per client, in sequenza

Status: OPEN.

Il lotto è un oggetto di ponte (`batch_id` nei job e un file `batches/<id>.json` con l'elenco dei job), non dell'agent.

- Annullare il lotto annulla i job non partiti; quello in corso segue la regola «solo SIGINT, attesa illimitata».
- Un lotto riparte dopo un riavvio di ponte (i job sono su disco).
- I job di agent diversi possono andare in parallelo solo con P60; qui tutti in sequenza.
- Dipende da P54 per l'argv; il programma di test usa `--remote-transport=local`.
