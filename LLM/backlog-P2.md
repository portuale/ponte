# P2 — Cache delle letture: appunti e decisioni

Status: done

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

## Implementazione (2026-12-02)

- `src/cache.rs`: `ReadCache` in `AppState` (`AppState::new`, `start_watcher`). `lookup(ns, argv, timeout, wait, force)` ritorna `View {value, fresh, other_argv, computing}`; un solo ricalcolo per chiave alla volta; i fallimenti (spawn/timeout) si ritentano dopo 30 s.
- Invalidazione: contatore di generazione. Il watcher confronta ogni 2 s un'impronta (mtime e dimensione) di `/var/db/pkg` (profondità 1), `/etc/portage`, world, `package.use/keywords/mask`, cache eix, `timestamp.chk`. Variabili di test: `PONTE_VDB_DIR`, `PONTE_PORTAGE_DIR`, `PONTE_TIMESTAMP_CHK`.
- Perché polling e non inotify: nessuna dipendenza nuova, funziona con percorsi non ancora esistenti, nessun evento perso; costo trascurabile rispetto a ~17 s di `emerge -pu`.
- Pagina: `src/pages_ops.rs` (`plan_view`, `fragment_updates_plan`), template `updates_plan.html` (blocco con `data-stale`, `aria-busy`, polling ogni 2 s solo se obsoleto) e `updates_apply.html` (conflitti e "Aggiorna tutto", aggiornato fuori banda dal frammento). Un piano mai calcolato si attende fino a 1,5 s, poi "calcolo in corso". All'avvio il piano predefinito si precalcola (`warm_default_plan`).
- Test: `src/cache.rs` (unit) e `tests/frontend_ops.rs` (`updates_cached_list_turns_obsolete_after_a_system_change`, `updates_reopen_is_served_from_cache`, `updates_fragment_*`).
- P17 (2026-12-04): API e altre letture via `lookup_fresh`, invalidazione a fine job. Resta il ricalcolo eager (P23).
- P23 (2026-12-04): ricalcolo eager (`cache::spawn_eager`), frammento `read_pending.html` per Installati/Scopri/depclean; residui in P26.
