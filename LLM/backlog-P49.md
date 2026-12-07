# P49 — grafo delle dipendenze degli installati

Status: DONE 2026-12-07 (branch main; era: OPEN). Residui: P50.

Progetto (2026-12-07, concordato con il proprietario):
- Dati: `sestante qdepends -r -p --json "*"` (una riga JSON per pacchetto, deps
  di runtime e post già valutate con i flag USE; le alternative `|| ( )`
  arrivano appiattite), slot da `qlist`, `@world` dal file world, `@system` e
  `@profile` dai file `packages` della catena del profilo (`*atomo` = system,
  `atomo` = profile, `-` e `-*` rimuovono).
- Risoluzione degli archi: atomo -> pacchetti installati per `categoria/nome`
  (e slot se indicato); gli operatori di versione e i blocker si ignorano (i
  blocker non sono archi).
- Cluster: chiusura delle dipendenze di ciascun set; ogni pacchetto va nel
  primo set che lo raggiunge nell'ordine system, profile, world, altrimenti
  «senza set» (candidati di depclean). Ogni nodo riporta anche tutti i set che
  lo raggiungono e quelli che lo nominano direttamente.
- UI a livelli: panoramica dei cluster con archi aggregati, espansione di un
  cluster (i più usati per primi, il resto raggruppato), vicinato di un
  pacchetto; nodi molto usati (glibc, gcc...) nascosti di default; archi
  evidenziati solo sul nodo scelto; «perché è installato?» = percorso più breve
  da un set; ricerca che evidenzia i pacchetti e porta il cluster a vista.
- Libreria: Cytoscape.js 3.30.4 (MIT), layout `cose` incluso, nessuna
  estensione, nessuna build.

Fatto:
- `src/depgraph.rs`: `parse_atom` (categoria/nome e slot; operatori, blocker,
  USE-dep e `::repo` ignorati o tolti), `parse_qdepends`, `build` (archi per
  nome e slot, 284 atomi senza installato contati come `unresolved`),
  `parse_packages` (`*atomo` system, `atomo` profile, `-*` e `-` rimuovono),
  `analyse` (chiusura per set, cluster per priorità, grado), `to_json`;
  rotte `GET /api/v1/depgraph` e `GET /graph`.
- `static/depgraph.js`: funzioni pure (`indexGraph`, `members`, `whyPath`,
  `searchNodes`, `matchSet`, `neighbourhood`, `buildScene`), testate in
  `tests/js/depgraph.test.mjs`; `<ponte-depgraph>` con Cytoscape: i gruppi
  aperti sono disposti ciascuno per conto proprio (`cose` in un'istanza senza
  schermo per i pacchetti collegati tra loro, griglia per gli altri) e
  affiancati, i cluster chiusi in colonna a sinistra.
- Test: unità in `src/depgraph.rs`, HTTP con `sestante` finto in
  `tests/read_api.rs`, JS con `node --test`; in Chrome (headless, protocollo di
  debug) con i dati veri: panoramica, apertura di `@world`, `@system` e
  `@profile`, ricerca di `sqlalchemy` e `portage`, percorso fino a
  `virtual/package-manager`, vicinato.

Note:
- `qdepends` appiattisce i gruppi `|| ( )`: tutte le alternative installate
  diventano archi.
- Gli operatori di versione non sono valutati; un pacchetto con due versioni
  in slot diversi riceve l'arco da ogni dipendenza che non nomina lo slot.
- Con la ricerca, i pacchetti trovati ma non disegnati si vedono nell'elenco e
  compaiono (con il loro cluster aperto) quando si sceglie il risultato.
- `needed_by` conta i dipendenti nel grafo completo; è la soglia dei nodi
  «molto usati».
