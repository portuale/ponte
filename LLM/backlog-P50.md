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
