# P64 — Installati per client: confronto e azioni

Status: bloccata (portuale: `mrg` non rimuove pacchetti su un client).

La lista degli installati di un client c'è (P59, `/installed?client=…`); mancano il confronto col piano e le azioni.

- Confronto con il piano di aggiornamento del client: richiede l'anteprima vera (P62).
- Azioni «Aggiorna» e «Rimuovi» a partire dalla lista, con l'argv di P54/P55.
- Come per il resto, il job va sull'agent e la coda mostra la destinazione.

## Fatto (2026-12-23)

- Colonna «Aggiornamento» in `/installed?client=…`: link all'anteprima con
  `categoria/pacchetto` precompilato; la versione che l'ultima anteprima
  riuscita del client installerebbe (`client_preview::latest_planned`).
- «Rimuovi» non si può: un run remoto di `mrg` rifiuta le azioni («remote runs
  install, not actions»). La richiesta a portuale non è stata fatta: decide il
  proprietario.

## Risposta di portuale (2026-12-23)

- Rimozione remota: non esiste, `mrg --remote-hostname … --unmerge` è rifiutato anche con `-p`. Sarebbe una funzione nuova, da decidere col proprietario.
- `@world`: `mrg --getbinpkgonly --update --deep --newuse --remote-hostname <h> [--pretend] @world` funziona dalla CLI (#1129, in main; solo `--update` ha un test remoto). L'allowlist `mrg` dell'agent non ammette i tre flag: portuale chiede al proprietario e poi dà branch e commit.

2026-12-23: approvate dal proprietario di portuale la rimozione remota (portuale #1167, `mrg --remote-hostname <h> --unmerge [--pretend] <cat/pn>`) e l'ammissione di `-u -D -N` nell'agent (#1168). In lavorazione su `backlog/open-1222`, non ancora in main; sintassi, formato dell'anteprima e commit in arrivo.

2026-12-23: portuale #1167 ora comprende anche `mrg --remote-hostname <h> --depclean [--pretend] [atomi]`, calcolato dallo stato del client, con la stessa ammissione nell'agent di `--unmerge`.
