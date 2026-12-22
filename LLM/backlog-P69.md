# P69 — argv dei job locali contro l'allowlist

Status: done.

Controllati con `portuale_agent_proto::validate_argv`: install, remove, depclean, sync, update (ogni opzione di «Argomenti extra» e le caselle), `dispatch-conf`, `etc-update`. Non controllati: la shell root (vettore fisso fuori da `validate_argv`) e il percorso del programma (`split_program` è nell'agent).

- Passavano tutti i job degli endpoint.
- Rifiutati: `--jobs` senza numero, `--jobs` > 16 (ponte arrivava a 64, l'API di installazione non aveva tetto), `--backtrack` > 100 (ponte 1000): ora ponte li rifiuta subito.
- Rifiutato anche `--complete-graph`: P70.
- I tetti dell'agent sono privati in portuale: se cambiano vanno ricopiati in `src/validate.rs`.
