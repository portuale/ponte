# Ponte — backlog

Regole (le stesse di portuale, vedi `portuale/LLM/skills/portuale-slice-delivery`):

- I numeri `P<n>` sono **sequenziali e non si riusano mai**. Prima di aprirne uno si cerca il successivo libero (ultimo usato: **P18**).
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

Controllo: `python3 -I LLM/tools/backlog_check.py` (P16) prima di ogni commit che tocca il backlog.

## Aperte

1. **P1 — DONE 2026-12-03 (branch `batch/p1-p9-p11-p13-p16`; era: OPEN). Strumenti: opzioni in formato lungo, con descrizione.** `tools::Flag` (corta, lunga, descrizione); il browser può mandare l'una o l'altra, all'applet arriva sempre la lunga. Forme lunghe verificate a mano su `sestante` (l'help non le elenca): qlop `--lastmerge/--time/--average/--unmerge/--running`, qlist `--installed`, `revdep-rebuild --pretend`. Vale anche per la scheda Cronologia emerge di `/logs`; i test di rifiuto restano.
2. **P2 — DONE 2026-12-02 (commit «feat: cache delle letture»; era: OPEN). Cache delle letture** (roadmap 5 di `architecture.md`). Implementata in `src/cache.rs`: chiave = argv, `stale-while-revalidate`, una sola ricalcolazione condivisa, invalidazione per generazione da un watcher a polling di mtime (2 s) su VDB, world, `/etc/portage`, cache eix e `timestamp.chk` (niente inotify: nessuna dipendenza nuova e regge percorsi assenti). `/updates` mostra subito l'elenco in cache, in grigio e con avviso se obsoleto, "Aggiorna tutto" disabilitato, frammento `/fragments/updates-plan` con debounce sui checkbox. Dettagli in `LLM/backlog-P2.md`. Residuo: P17.
3. **P3 — OPEN. Avanzamento del piano, lato ponte** (`architecture.md` §5.1). Lettura in streaming delle letture lente con l'ultimo evento `progress` e frammento `/fragments/plan-progress` (polling ~1 s). Senza eventi di portuale si possono già mostrare il tempo trascorso e l'ultima riga di stderr (per esempio "[gentoo] Local copy of remote index…"). **Parte lato portuale:** P4.
4. **P4 — BLOCCATA (repo `portuale`, #977, piano `LLM/02.977-resolver-progress-event.opus.md` in main, rivisto 2026-12-03). Avanzamento del piano, lato resolver.** Contatori atomici e evento `progress` su `PORTUALE_EVENT_FD`; S0 misura il costo su `emerge -puDN @world` (istruzioni ≤ 1%) e si ferma se lo supera. D9 decisa, subordinata alla misura.
5. **P5 — OPEN. `/updates`: "Aggiorna tutto" con piano in conflitto.** Il piano con conflitti di slot è parziale (exit 1); il bottone resta attivo. Decidere se disattivarlo, chiedere conferma o lasciarlo.
6. **P6 — OPEN. Registrare `user_extra` nel job** (§2.1 di `architecture.md`): `Job` salva solo `argv`, quindi non si sa quali token vengono dal testo libero. Servono il campo, la pagina del job e i test.
7. **P7 — OPEN. Installati: depclean e colonne mancanti.** Bottone depclean (il pretend è già inline), colonne slot, repo, data di installazione se si ricavano da `sestante`/eix.
8. **P8 — OPEN. Aggiornamenti: escludere pacchetti dal piano.** Il wireframe prevede una casella per riga; il piano non si ricalcola per riga. Valutare `--exclude` (già citato nel segnaposto del campo "Argomenti extra") al posto delle caselle.
9. **P9 — DONE 2026-12-03 (branch `batch/p1-p9-p11-p13-p16`; era: OPEN). Pacchetto: elenco completo dei flag USE.** La pagina Pacchetto mostra il valore finale di ogni flag da `sestante equery uses <cp>` (~0,4 s), con bordo sulle flag impostate in `package.use`; se il comando fallisce torna all'elenco di `package.use` con il motivo.
10. **P10 — OPEN. Configurazione: schede Keyword, Mask e `make.conf` in sola lettura.** Oggi "in arrivo".
11. **P11 — DONE 2026-12-03 (branch `batch/p1-p9-p11-p13-p16`; era: OPEN). Badge keyword fisso su amd64.** L'arch viene da `portuale portageq envvar ARCH` (letto una volta), con ripiego sul nome della macchina; `*` e `~*` contano come l'arch, `-*` come escluso. L'arch compare nell'intestazione della tabella Versioni.
12. **P12 — OPEN. Badge "Aggiornabile" approssimato in Scopri:** confronta solo l'ultima versione disponibile con l'ultima installata, senza slot né keyword. Usare il piano degli aggiornamenti (dopo P2) o la risoluzione per slot.
13. **P13 — DONE 2026-12-03 (branch `batch/p1-p9-p11-p13-p16`; era: OPEN). Verifiche mancanti di Strumenti e Log.** Dal vivo: `revdep-rebuild --pretend` come job fino in fondo (~3 min; exit 1 = librerie rotte trovate, ora verdetto come per qcheck; i risultati portano a P18); `qcheck` completo come job (4.637 righe, 158 KB, pagina del job in 1 ms); qlop `--time/--average/--unmerge/--running` in Strumenti e in `/logs` (`elogv` è già la pagina Log); barra coda con un job attivo mostra `sestante revdep-rebuild --pretend`. Trovato e corretto: un job che non parte (cartella dei job non scrivibile) falliva senza motivo, ora `Job.error`, stderr del server e pagina del job lo dicono. `qlop --running` da non-root è euristico (segnala un merge di ieri), quindi non va nella barra della coda.
14. **P14 — OPEN. Stato di agent, eix e sync nella sidebar.** Oggi testo fisso ("non disponibile", "sconosciuto"). Per eix e ultimo sync si può leggere da non-root (mtime della cache eix, `metadata/timestamp.chk`); per l'agent serve P15.
15. **P15 — BLOCCATA (`portuale-agent`, repo `portuale` #976, piano `LLM/02.976-portuale-agent-v0.opus.md` in main, rivisto 2026-12-03; `validate_argv` aspetta anche #981). Tutto ciò che richiede l'agent**, già descritto in `architecture.md` §8: roadmap 2, 3, 4, 6, 7, 8 (agent v0, ponte ⇄ agent, eventi e prompt `--ask`, applet sestante che scrivono, shell root, catalyst). Diventa una voce per fetta quando l'agent esiste.
16. **P16 — DONE 2026-12-03 (branch `batch/p1-p9-p11-p13-p16`; era: OPEN). Script di controllo del backlog.** `python3 -I LLM/tools/backlog_check.py` (e `--self-test`): voce su una riga senza sottopunti, numeri unici, «ultimo usato» uguale al massimo, stati ammessi, data e `era:` sulle voci chiuse, BLOCCATA con il motivo, `Status:` dei file `LLM/backlog-P<n>.md` coerente con la voce.
17. **P17 — OPEN. Cache: letture ancora dirette e ricalcolo eager.** `/api/v1/updates`, `/fragments/updates-rows`, Installati, Scopri e `catalog::pretend_preview` chiamano ancora `cli::run_read` senza cache (l'API richiede un risultato fresco: usare la cache solo se `fresh`, altrimenti aspettare il ricalcolo). Non fatto in P2: ricalcolo in background subito dopo l'invalidazione (oggi parte alla prima visita, per non far competere `emerge -p` con una compilazione in corso) e invalidazione a fine job (oggi la copre il watcher entro ~2 s). Da misurare dal vivo: tempo reale di `/updates` a cache calda su un sistema vero.
18. **P18 — BLOCCATA (repo `portuale`, da aprire con un numero libero lì). `sestante revdep-rebuild` segnala come rotti tre firmware Qualcomm** (`/lib/firmware/ath10k/WCN3990/…/wlanmdsp.mbn` di `sys-kernel/linux-firmware` «needs CORE_USER.so»): non legge `/etc/revdep-rebuild/*` (`SEARCH_DIRS_MASK`) e scansiona `/lib` per intero. Da confrontare con `revdep-rebuild -p` reale prima di correggere.

## Chiuse

- **P0 — DONE 2026-12-02. Esempio del formato.** Le pagine del wireframe (Scopri, Pacchetto, Installati, Aggiornamenti, Coda, Configurazione, Strumenti, Terminale), il banner dei conflitti di slot, il logo, la pagina Log al posto di `elogv` e gli applet di sola lettura in Strumenti sono nella storia di git (`git log`); non ricevono un numero a posteriori.
