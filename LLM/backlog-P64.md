# P64 — Installati per client: confronto e azioni

Status: done.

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

2026-12-23: portuale #1167 e #1168 committati su `backlog/open-1222` (`9de59c3c9`), non in main.

- Sintassi: `mrg --remote-hostname <h> --unmerge [--pretend] <cat/pn>...`; `--depclean [--pretend] [<cat/pn>...]`; `mrg --getbinpkgonly -uDN --remote-hostname <h> [--pretend] @world`. Le rimozioni non richiedono `--getbinpkgonly`; l'agent le rifiuta senza `--remote-hostname`.
- Anteprima: dopo il preflight `Remote: <h>`, la solita vista, un `would unmerge <cat>/<pn>-<ver>` per pacchetto, poi `would unmerge <N> package(s)`. Esecuzione: `>>> Remote unmerged <cat>/<pf>`. Uscita 0 ok, 1 rifiuto/atomo senza corrispondenza/errore, 2 uso.
- **Non offrire il depclean remoto** finché portuale #1170 non è in main: un `mrg` install non registra il world del client, quindi il depclean rimuoverebbe quanto installato. #1170 ammette anche `--oneshot` nella classe `mrg` dell'agent.
- Il depclean remoto rifiuta se il profilo del client non dà pacchetti di sistema o se servirebbe il controllo dei link alle librerie.

2026-12-23: portuale #1170 committato sul branch (`b1c86c253`), non in main (gate di merge in corso, poi decide il proprietario). Un install remoto registra il world del client; `mrg` ha `--oneshot`/`-1`, ammesso anche dall'agent.

- Il depclean va offerto **solo passando dall'anteprima**: i pacchetti installati prima di #1170 non sono nel world del client (`mrg --noreplace --getbinpkgonly … <atomi>` li registra).
- Non usare `--onlydeps` per dire «non installare il target»: oggi lo installa (#1172). Ponte non lo usa.

2026-12-23: in main di portuale (`dba219841`). Fatto:

- `/clients/{nome}/remove` (`src/pages_removal.rs`): anteprima `--unmerge`/`--depclean --pretend`, poi esecuzione. Il job vero parte solo da un'anteprima riuscita, non vuota, di meno di 15 minuti, non ancora usata e coerente col registro attuale.
- `@world` da solo nella pagina aggiornamenti e nei lotti diventa `--update --deep --newuse @world`; gli altri set restano rifiutati.
- Casella `--oneshot`, già spuntata arrivando da «Aggiorna…», perché da #1170 un install remoto scrive il world del client.
- L'elenco degli installati si rilegge dopo un install, update o rimozione finiti dopo la cache.

## Provato con un client vero (2026-12-23, `tests/vm/guest-p64.sh`, portuale `dba219841`)

- Riusciti: ledger letto dal client, depclean in anteprima (0 pacchetti), rimozione con anteprima ed esecuzione, elenco degli installati riletto dopo la rimozione.
- `@world`: l'argv passa e `mrg` risolve, ma sul client di prova l'anteprima fallisce perché nel PKGDIR non ci sono i binari che il suo sistema richiede. Un aggiornamento `@world` riuscito non è provato.
- Non provati: `--oneshot`, un depclean che rimuove qualcosa.
