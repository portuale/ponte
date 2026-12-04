# P24 — Configurazione: profilo Portage in sola lettura

Status: done 2026-12-04 (branch main). Residui: P27.

## Cosa manca

La scheda `make.conf` di P10 mostra solo le variabili assegnate nei file
`make.conf` (file singolo o directory `make.conf/`). Non mostra:

- il profilo Portage attivo (`eselect profile show`, `make.profile`);
- le variabili che arrivano dal profilo o da `make.conf` annidati via
  `source`, quindi il valore effettivo visto da Portage.

## Perché è un residuo

P10 chiedeva esplicitamente le tre schede in sola lettura con i file
indicati; il profilo era nella vecchia etichetta della scheda
(«make.conf e profilo») ma non nel task. Serve una decisione su come
mostrare i valori derivati senza eseguire `emerge`/`portageq` a ogni
visita e senza duplicare la logica di Portage.

## Possibile direzione

- Leggere `make.profile` come symlink e mostrare il nome del profilo;
- mostrare `eselect profile show` come lettura breve, con cache;
- valutare `portageq envvar` per i valori effettivi solo se il costo è
  accettabile, altrimenti limitarsi ai file.
