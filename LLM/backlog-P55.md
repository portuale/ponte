# P55 — Lotti multi-host: un job per client, in sequenza

Status: DONE.

Il lotto è un oggetto di ponte (`batch_id` nei job e un file `batches/<id>.json` con l'elenco dei job), non dell'agent.

- Annullare il lotto annulla i job non partiti; quello in corso segue la regola «solo SIGINT, attesa illimitata».
- Un lotto non riparte da solo dopo un riavvio di ponte: i job sono solo in memoria (vedi «Riavvio»).
- I job di agent diversi possono andare in parallelo solo con P60; qui tutti in sequenza.
- Dipende da P54 per l'argv; il programma di test usa `--remote-transport=local`.

## Riavvio (S12, 2026-12-08)
`JobManager::new` crea una mappa vuota in memoria e nessun file di stato
dei job viene riletto all'avvio (solo i log `<id>.log` restano su disco),
quindi dopo un riavvio i job di un lotto non esistono piu`. `BatchManager::new`
rilegge `batches/<id>.json` con `load_batches`, e `BatchManager::status_of`
restituisce `Interrupted` appena un item punta a un job che non c'e` piu`
(`jobs.get(&item.job_id)` = `None`); la pagina del lotto lo mostra come
«interrotto».

«Riprendi gli host rimasti» (un nuovo lotto con i client non ancora
completati) e` solo una proposta di S12: non e` implementato e aspetta la
conferma del proprietario.
