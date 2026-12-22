# P50 — grafo delle dipendenze: rifiniture

Status: OPEN.

Dopo P49:
- dipendenze di build (`qdepends -d -b`) con un interruttore e un colore degli
  archi diverso;
- operatori di versione e slot più precisi negli archi (oggi per nome e slot);
- cluster alternativi (per categoria) con un selettore;
- `@world_sets` oltre al file world;
- paginazione dei pacchetti di un cluster oltre i 150 mostrati e vista dei
  «rimanenti» come un nodo;
- layout calcolato una volta sul server e tenuto in cache finché il vdb non
  cambia (oggi `cose` nel browser a ogni apertura);
- aggiornamento del grafo quando cambia il vdb (oggi si ricarica la pagina);
- tastiera e lettori di schermo, e una tabella alternativa dei pacchetti con i
  loro set e dipendenti;
- una prova in un browser dell'utente (resa dei colori, dimensioni, lentezza
  con tutti i cluster aperti).

## Fatto

- 2026-12-22: vista a tabella `/graph/table` (resa dal server, senza JS): filtri per testo e set, 200 righe per pagina, da «Richiede»/«Richiesto da» si passa ai pacchetti collegati. Provata con i dati veri (2.200 pacchetti, ~0,1 s).
- 2026-12-22: dipendenze di build e installazione (`DEPEND`, `BDEPEND`, `IDEPEND`) contate nei set, come `emerge --depclean` (prima 210 pacchetti risultavano «senza set», 191 a torto; ora 12, di cui 11 nella lista di `depclean`); archi tratteggiati a richiesta, colonna «Per la build di» nella tabella. Resta l'approssimazione sugli slot: `depclean` toglie anche versioni vecchie in altri slot che il grafo tiene.
- 2026-12-22: i set statici nominati in `world_sets` (anche annidati) contano come `@world`; quelli calcolati da Portage non sono seguiti. Su questa macchina `world_sets` è vuoto: provato solo con file di test.
- 2026-12-22: oltre i 150 pacchetti di un gruppo c'è un nodo «altri N» (e un bottone nel pannello) che ne mostra altri 150.
- 2026-12-22: la pagina aperta chiede ogni 30 s `/api/v1/depgraph/revision`; se pacchetti o set sono cambiati offre un bottone che ricarica il grafo tenendo aperto e selezionato quel che c'era.
