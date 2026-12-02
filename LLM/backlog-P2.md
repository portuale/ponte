# P2 — Cache delle letture: appunti e decisioni

Voce di backlog: `docs/backlog.md` P2. Roadmap 5 di `docs/architecture.md`. Prerequisito utile di P3.

## Decisioni sulla vista (UX), concordate con l'utente

- `/updates` mostra subito l'ultimo risultato in cache, mai una pagina vuota in attesa.
- Tre stati:
  - **fresca**: cache coerente con gli argomenti correnti e non invalidata, colori normali.
  - **obsoleta**: testo grigio a basso contrasto più scritta "Elenco di N min fa, obsoleto".
  - **in calcolo**: ricalcolo in corso; a fine calcolo passa a fresca.
- Cause di obsolescenza, con messaggi distinti:
  - (a) il sistema è cambiato (inotify su VDB, world, `/etc/portage`, cache eix);
  - (b) le opzioni selezionate (`--deep`, `--newuse`, `--with-bdeps`…) non corrispondono a quelle con cui l'elenco è stato calcolato.
- Cambio di un checkbox: se per la nuova combinazione esiste una cache valida la si mostra fresca; altrimenti si mostra l'ultima combinazione calcolata, in grigio, e parte il calcolo. **I checkbox restano sempre attivi.**
- Il ricalcolo parte in automatico all'apertura e al cambio di checkbox, con debounce di ~500 ms per non lanciare più `emerge` da ~17 s in sequenza.
- Accessibilità: oltre al grigio, la scritta di avviso, `aria-busy`/`aria-live` sul contenitore e un attributo `data-stale` come aggancio CSS.
- **"Aggiorna tutto" è disabilitato finché la vista è obsoleta o in calcolo**, per non applicare un piano diverso da quello mostrato. Si riabilita a ricalcolo finito.

## Già deciso nel backlog

Chiave di cache = argv normalizzato; invalidazione con inotify; `stale-while-revalidate`.
