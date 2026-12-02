# Ponte — backlog

Regole (le stesse di portuale, vedi `portuale/LLM/skills/portuale-slice-delivery`):

- I numeri `P<n>` sono **sequenziali e non si riusano mai**. Prima di aprirne uno si cerca il successivo libero (ultimo usato: **P17**).
- Ogni **residuo** di un lavoro ha un proprio numero: nulla resta solo in un messaggio di commit o in una risposta.
- Una voce chiusa porta lo stato, la data e **una riga di motivazione**: `**<STATO> <data> (…; era: OPEN …)**`.
  - **DONE** — fatto, con il commit.
  - **WITHDRAWN** — la premessa era sbagliata o il lavoro è stato rimosso; si dice perché.
  - **WONTFIX** — problema reale che il proprietario decide di non risolvere; si dice cosa è stato misurato e cosa lo sostituisce.
  - **CANTFIX** — la condizione oggi non può essere soddisfatta; prima di usarlo si ricontrolla che valga ancora.
  - **non riproducibile** — chiusa come WITHDRAWN o DONE, con la prova del tentativo fallito.
- La voce si chiude **nello stesso commit** che chiude l'ultima fetta del lavoro.
- Una voce **BLOCCATA** dice da cosa (qui quasi sempre `portuale-agent`, un lavoro nel repo `portuale`).
- Un lavoro non finito non si dichiara chiuso: il resto prende un numero nuovo.

Da fare: uno script di controllo (numeri duplicati, stati ammessi, motivazione presente) sul modello di `doc_status_check.py` di portuale → P16.

## Aperte

1. **P1 — OPEN. Strumenti: opzioni in formato lungo, con descrizione.** Nella pagina Strumenti (`src/tools.rs`, `templates/tool.html`) le opzioni degli applet devono usare il formato lungo quando esiste (`-l` → `--lastmerge`), meglio se con una descrizione in italiano visibile accanto. Per ogni applet si verifica con `sestante <applet> --help` quale forma lunga esiste davvero; dove manca si tiene la corta con la descrizione. L'allowlist accetta entrambe le forme e passa all'applet la lunga; i test di rifiuto restano (`qlop -n` non valido). Anche la scheda Cronologia emerge di `/logs` (flag di `qlop`) segue la stessa regola.
2. **P2 — DONE 2026-12-02 (commit «feat: cache delle letture»; era: OPEN). Cache delle letture** (roadmap 5 di `architecture.md`). Implementata in `src/cache.rs`: chiave = argv, `stale-while-revalidate`, una sola ricalcolazione condivisa, invalidazione per generazione da un watcher a polling di mtime (2 s) su VDB, world, `/etc/portage`, cache eix e `timestamp.chk` (niente inotify: nessuna dipendenza nuova e regge percorsi assenti). `/updates` mostra subito l'elenco in cache, in grigio e con avviso se obsoleto, "Aggiorna tutto" disabilitato, frammento `/fragments/updates-plan` con debounce sui checkbox. Dettagli in `LLM/backlog-P2.md`. Residuo: P17.
3. **P3 — OPEN. Avanzamento del piano, lato ponte** (`architecture.md` §5.1). Lettura in streaming delle letture lente con l'ultimo evento `progress` e frammento `/fragments/plan-progress` (polling ~1 s). Senza eventi di portuale si possono già mostrare il tempo trascorso e l'ultima riga di stderr (per esempio "[gentoo] Local copy of remote index…"). **Parte lato portuale:** P4.
4. **P4 — BLOCCATA (repo `portuale`, da aprire con un numero libero lì). Avanzamento del piano, lato resolver.** Contatori atomici (`nodes`, `deps`, `restarts`, `phase`) e timer a ~250 ms che scrive un evento `progress` su `PORTUALE_EVENT_FD`, solo se qualcosa è cambiato. Prima si **misura** il costo su `emerge -puDN @world`, e si rinuncia ai contatori che costano più dell'1%. Test di contratto sul formato. Decisione D9 in attesa.
5. **P5 — OPEN. `/updates`: "Aggiorna tutto" con piano in conflitto.** Il piano con conflitti di slot è parziale (exit 1); il bottone resta attivo. Decidere se disattivarlo, chiedere conferma o lasciarlo.
6. **P6 — OPEN. Registrare `user_extra` nel job** (§2.1 di `architecture.md`): `Job` salva solo `argv`, quindi non si sa quali token vengono dal testo libero. Servono il campo, la pagina del job e i test.
7. **P7 — OPEN. Installati: depclean e colonne mancanti.** Bottone depclean (il pretend è già inline), colonne slot, repo, data di installazione se si ricavano da `sestante`/eix.
8. **P8 — OPEN. Aggiornamenti: escludere pacchetti dal piano.** Il wireframe prevede una casella per riga; il piano non si ricalcola per riga. Valutare `--exclude` (già citato nel segnaposto del campo "Argomenti extra") al posto delle caselle.
9. **P9 — OPEN. Pacchetto: elenco completo dei flag USE.** eix non lo fornisce: oggi si mostrano solo i flag già in `package.use`. Cercare un applet di lettura (`sestante euse`, `epkginfo`) che dia il valore effettivo.
10. **P10 — OPEN. Configurazione: schede Keyword, Mask e `make.conf` in sola lettura.** Oggi "in arrivo".
11. **P11 — OPEN. Badge keyword fisso su amd64.** `keyword_status` in `src/catalog.rs` assume amd64; leggere l'architettura dell'host (ARCH del profilo) e gestire gli altri casi.
12. **P12 — OPEN. Badge "Aggiornabile" approssimato in Scopri:** confronta solo l'ultima versione disponibile con l'ultima installata, senza slot né keyword. Usare il piano degli aggiornamenti (dopo P2) o la risoluzione per slot.
13. **P13 — OPEN. Verifiche mancanti di Strumenti e Log.**
    - `revdep-rebuild -p` come job (oltre 60 s) mai eseguito fino in fondo;
    - flag `-t`, `-a`, `-u` di `qlop` nella scheda Cronologia emerge e nell'applet;
    - `elogv`/`qcheck` con output grande;
    - barra coda con un job attivo dopo il cambio di nome del programma.
14. **P14 — OPEN. Stato di agent, eix e sync nella sidebar.** Oggi testo fisso ("non disponibile", "sconosciuto"). Per eix e ultimo sync si può leggere da non-root (mtime della cache eix, `metadata/timestamp.chk`); per l'agent serve P15.
15. **P15 — BLOCCATA (`portuale-agent`). Tutto ciò che richiede l'agent**, già descritto in `architecture.md` §8: roadmap 2, 3, 4, 6, 7, 8 (agent v0, ponte ⇄ agent, eventi e prompt `--ask`, applet sestante che scrivono, shell root, catalyst). Diventa una voce per fetta quando l'agent esiste.
16. **P16 — OPEN. Script di controllo del backlog:** numeri duplicati, stati ammessi, motivazione sulle voci chiuse, intestazione `Status:` dei piani.
17. **P17 — OPEN. Cache: letture ancora dirette e ricalcolo eager.** `/api/v1/updates`, `/fragments/updates-rows`, Installati, Scopri e `catalog::pretend_preview` chiamano ancora `cli::run_read` senza cache (l'API richiede un risultato fresco: usare la cache solo se `fresh`, altrimenti aspettare il ricalcolo). Non fatto in P2: ricalcolo in background subito dopo l'invalidazione (oggi parte alla prima visita, per non far competere `emerge -p` con una compilazione in corso) e invalidazione a fine job (oggi la copre il watcher entro ~2 s). Da misurare dal vivo: tempo reale di `/updates` a cache calda su un sistema vero.

## Chiuse

- **P0 — DONE 2026-12-02. Esempio del formato.** Le pagine del wireframe (Scopri, Pacchetto, Installati, Aggiornamenti, Coda, Configurazione, Strumenti, Terminale), il banner dei conflitti di slot, il logo, la pagina Log al posto di `elogv` e gli applet di sola lettura in Strumenti sono nella storia di git (`git log`); non ricevono un numero a posteriori.
