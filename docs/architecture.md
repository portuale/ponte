# Ponte — Architettura

- Data: 2026-12-01
- Stato: **bozza**. Decisioni prese (2026-12-01):
  - server web unico `ponte`, **non-root** (ex `banchina-daemon`);
  - frontend HTMX + isole JS;
  - **`portuale-agent`**: demone root avviato da systemd via socket, lancia un processo nuovo per ogni comando, **possiede PTY, log ed emulatore di terminale**; ponte chiede solo la *finestra* di righe che gli serve, alla frequenza che gli serve;
  - eventi strutturati da portuale/sestante verso l'agent;
  - shell root nel browser dietro flag;
  - sestante: si parte dagli applet in sola lettura, poi si aprono quelli che scrivono (`/etc/portage`, catalyst, …).
- Precedente: [`superpowers/specs/2026-11-30-ponte-design.md`](superpowers/specs/2026-11-30-ponte-design.md) (MVP `ponte-daemon`). API REST, validazione atom e template restano.
- Wireframe delle pagine: [`wireframe/`](wireframe/README.md).

## 0. Cosa cambia rispetto all'MVP

| Tema | MVP (30/11) | Ponte |
|---|---|---|
| Processi | 1 demone root | `ponte` (non-root) + `portuale-agent` (root, socket-activated) |
| Esecuzione comandi | pipe dal demone | l'agent lancia un processo **nuovo** per comando, in una PTY sua |
| Output | file → SSE testo | l'agent emula il terminale e indicizza le righe; ponte chiede **finestre** e riceve **diff** |
| Interattività | nessuna | input, prompt `--ask` con bottoni, modalità attach raw per shell/editor |
| Progresso | nessuno | eventi strutturati (NDJSON) da portuale/sestante all'agent |
| Job | in memoria | gestiti dall'agent, su disco, sopravvivono al riavvio di ponte e dell'agent |
| Config | ponte scrive i file | li scrivono portuale/sestante, lanciati dall'agent |

## 1. Topologia

```
 browser                 ponte (utente `ponte`)              portuale-agent (root)                 processi per comando
┌────────────┐ HTTP  ┌──────────────────────────┐ unix  ┌──────────────────────────────┐ fork/exec ┌───────────────────────┐
│ HTMX       │◀─────▶│ pagine, frammenti, REST  │◀─────▶│ allowlist argv, coda job     │──────────▶│ portuale emerge …      │
│ viewer     │  WS   │ hub WS, cache letture    │       │ PTY master + log grezzo      │  PTY      │ sestante euse/catalyst │
│ terminale  │◀─────▶│ adattatore finestre→WS   │       │ emulatore + indice righe     │◀──────────│  └ eventi NDJSON       │
└────────────┘       └────────────┬─────────────┘       │ eventi, stato job            │           └───────────────────────┘
                                  │ letture non-root    └──────────────────────────────┘
                                  ▼
                     portuale emerge -p --json, portageq,
                     sestante (applet di sola lettura)
```

- **ponte**: unico server verso il browser (HTML, REST, WebSocket stessa origine). Non-root. Non tocca mai direttamente VDB, `/etc/portage`, world.
- **portuale-agent**: unico pezzo root. Riceve richieste su `/run/portuale/agent.sock`, controlla l'argv contro un'allowlist, lancia `portuale`/`sestante` come **processi nuovi** (nessuna cache globale condivisa, nessuno stato tra comandi: portuale resta un programma per-invocazione, come è scritto). Tiene PTY, log, emulatore, eventi.
- Nessuna crittografia né autenticazione (brief). Socket unix con permessi `root:ponte 0660`; HTTP su `127.0.0.1` di default.

### 1.1 Dove vive l'agent

Crate **separato** nel workspace di portuale (`crates/portuale-agent`, binario proprio), non un applet del multicall `portuale`:

- le dipendenze dell'agent (emulatore di terminale, gestione PTY) non entrano nel binario `portuale`;
- `portuale` e `sestante` non cambiano architettura: l'agent li esegue con `exec`, come farebbe un utente da terminale;
- versione allineata a portuale (stesso workspace, stessa release): l'allowlist conosce le opzioni reali, perché usa **lo stesso parser** di `emerge` (crate condiviso, portuale #981).

Modifiche a portuale/sestante richieste: il canale eventi opt-in (§5, #977) e il parser condiviso della riga di comando di `emerge` (#981, deciso 2026-12-03 dopo la review di portuale `LLM/02.976-977-review.md`).

### 1.2 Perché non rendere portuale/sestante demoni residenti

Valutato e scartato per ora: portuale ha ~100 cache globali (`OnceLock`/`LazyLock`, soprattutto in `portage-repo`) che resterebbero vecchie dopo sync/merge, 858 `println!`/`eprintln!` verso stdout, `env::set_var`/`set_current_dir` e handler di segnale che modificano tutto il processo; il backend VDB redb ammette un solo processo alla volta (motivo di `vdb_ipc.rs`), quindi un demone che lo tiene aperto bloccherebbe l'`emerge` da terminale. L'agent con un processo per comando dà gli stessi vantaggi (niente sudo, job persistenti, API strutturata) senza toccare il resolver. Una cache di metadati residente si valuterà solo dopo aver misurato dove va il tempo di `emerge -puDN @world`.

## 2. Classi di comando

| Classe | Esempi | Chi lo lancia | Fase |
|---|---|---|---|
| **Lettura breve** | `portuale emerge -p --json`, `portageq`, `sestante eix --json`, `qlist`, `equery`, `eread` | ponte direttamente, non-root, pipe + timeout, risultato in cache | 1 |
| **Modifica portuale** | `emerge <atom>`, `--unmerge`, `--depclean`, `--sync`, `--select`/`--deselect` (world) | agent, job in PTY | 2 |
| **Applet sestante in sola lettura e lunghi** | `revdep-rebuild -p`, `qcheck`, `qtegrity`, `enalyze` | agent o ponte, a seconda della durata | 2 |
| **Applet sestante che scrivono** | `euse -E/-D -p` (`package.use`), `dispatch-conf`, `etc-update`, `eclean`, `emaint`, `eix-update`, `env-update`, `crossdev`, `catalyst *` | agent, job in PTY | 4+ (in ordine: `euse`, `eix-update`, `eclean`, `dispatch-conf`/`etc-update`, `catalyst`) |
| **Programma esterno** | `eselect` (`app-admin/eselect`, resta un'applicazione esterna per sempre: né portuale né sestante avranno un applet equivalente) | non lanciato da ponte; il cambio profilo (P36) usa `sestante profile set` sull'agent con `--allow-root-shell` | fatto per il profilo |
| **Shell root** | `bash -l` | agent, modalità attach | ultima, solo con il flag `--allow-root-shell` nella unit systemd dell'agent (il file allowlist dell'agent può solo restringere, mai portare flag che allargano); ammessa anche sul socket TLS, con audit su journald (uid o impronta del certificato) |

Verificato: `--pretend` gira da non-root (`privileges.rs` nega solo il merge); `/var/db/pkg` e `world` sono leggibili da tutti.

L'allowlist dell'agent è **per applet e per opzione** (tabella in un file di config dell'agent, non in ponte): un applet sestante nuovo diventa disponibile aggiungendo una riga, senza ricompilare ponte.

### 2.1 Argomenti liberi dell'utente

Alcune pagine (prima: Aggiornamenti, campo "Argomenti extra" accanto alle opzioni) permettono di aggiungere testo libero alla riga di comando. Da qui in poi ponte **non può più fidarsi dell'argv che costruisce**: il testo arriva dal browser.

- **Divisione in token senza shell.** Il testo viene diviso con regole tipo shell-words (spazi, apici singoli e doppi, backslash) e **nient'altro**: nessuna espansione di `$VAR`, `~`, glob, `` ` ``, `$( )`; `;`, `|`, `&`, `>` restano caratteri letterali e quindi falliscono la validazione. L'argv finale è un vettore passato a `execve`, mai a `sh -c`.
- **Un solo validatore, condiviso.** La funzione `validate_argv(applet, argv)` vive nel crate `portuale-agent-proto` e la usano **sia ponte** (per il ricalcolo `--pretend`, che gira senza agent) **sia l'agent** (prima di ogni `run`). Così l'anteprima e l'esecuzione reale accettano esattamente gli stessi argomenti. L'agent rivalida sempre: non si fida di ponte.
- **Cosa controlla**, per ogni token, con la tabella dell'allowlist (opzione, forme corta/lunga, `--opt=valore`, arità, tipo del valore: intero, enum, atomo, set):
  - opzione sconosciuta all'applet ⇒ rifiutata;
  - opzione che **cambia la classe del comando** (es. `--sync`, `--unmerge`, `--depclean`, `--config` dentro un job di aggiornamento) ⇒ rifiutata: per quelle esistono azioni dedicate;
  - opzioni che l'agent governa da sé (`--ask`, `--color`, `--jobs` oltre un massimo configurato) ⇒ rifiutate o limitate;
  - opzioni che spostano il sistema bersaglio (`--root`, `--config-root`, `--sysroot`, `--prefix`) ⇒ rifiutate in v1;
  - token posizionali ⇒ devono essere atomi o set validi (parser di `portage-dep`, nessuna esecuzione); quelli a forma di percorso (iniziano con `/` o `.`, finiscono in `.ebuild`, `.tbz2`, `.xpak`, `.gpkg.tar`) sono sempre rifiutati: da root un ebuild o un binpkg dato per percorso è codice arbitrario;
  - `--ignore-default-opts` ⇒ rifiutato dall'utente: lo aggiunge l'agent a ogni job `emerge` (vedi sotto);
  - assegnazioni d'ambiente (`MAKEOPTS=…`, `FEATURES=…`) ⇒ non accettate nel campo; un eventuale ambiente consentito passa da `env_allow` con la sua lista.
- **Un solo parser.** `validate_argv` non reimplementa la sintassi delle opzioni: legge l'argv con il parser condiviso di portuale (#981), quindi forme raggruppate (`-uDvN`) e opzioni a valore facoltativo (`--ask[=y|n]`, `--usepkg[=y|n]`) si interpretano come le interpreta `emerge`. Se validatore ed esecutore leggessero un token in modo diverso, si validerebbe una cosa e se ne eseguirebbe un'altra.
- **`EMERGE_DEFAULT_OPTS` non si applica** (deciso 2026-12-03): l'agent aggiunge `--ignore-default-opts` a ogni `emerge`, perché un `--ask` in `make.conf` bloccherebbe il job su una domanda a cui v0 non sa rispondere. Cadono anche le altre opzioni predefinite dell'utente (`--jobs`, `--keep-going`, `--quiet-build`, …). Perché anteprima ed esecuzione coincidano, **l'anteprima `--pretend` di ponte passa lo stesso flag** quando le esecuzioni passano dall'agent. L'ambiente del job è quello che systemd dà al servizio, più `TERM` imposto dall'agent; la richiesta non porta ambiente.
- **Errore leggibile.** Il rifiuto restituisce `{error: invalid_arg, index, token, reason}`; la UI lo mostra sotto il campo, evidenziando il token, prima ancora di avviare il job (validazione anche al ricalcolo dell'anteprima).
- **Tracciabilità.** `meta.json` del job registra l'argv completo e quali token vengono dal testo libero (`user_extra: [i, j, …]`), visibili nella pagina del job.
- **Ricordo.** L'ultimo testo usato resta nel browser (per pagina); preset salvati lato server si valuteranno dopo.

## 3. Protocollo ponte ⇄ agent

Socket unix, messaggi con lunghezza in testa (`u32` + payload). Controllo in JSON; i frame del terminale in un formato binario compatto (righe + stili, §4.3).

### 3.1 Job

| Richiesta | Risposta / effetto |
|---|---|
| `run {argv, user_extra?, cols, rows, env_allow?}` | `{job}` oppure `{error: not_allowed \| invalid \| invalid_arg {index, token, reason}}` (§2.1); il job entra in coda |
| `list` / `get {job}` | stato, argv, tempi, exit, `total_lines`, ultimo evento; tra gli stati c'è `orphaned` (job ancora in corsa ma output perso dopo un riavvio dell'agent) |
| `cancel {job}` | solo `^C` nella PTY, come un terminale (deciso 2026-12-03); niente SIGTERM/SIGKILL a tempo. Un job bloccato resta tale finché non esce: l'uccisione forzata esiste nell'agent (`kill`) ma ponte non la offre. Un `^C` durante la copia nella radice può oggi lasciare un pacchetto a metà: difetto di portuale, #980 |
| `kill {job}` | uccisione forzata di tutto il job; l'agent la rifiuta (`refused`) mentre un pacchetto è in merge. **Ponte non la usa** (decisione del proprietario: l'annullamento è solo `cancel`, attesa illimitata, nessun «Forza») |
| `input {job, data}` | byte (base64, al massimo 4096) scritti nella PTY |
| `answer {job, text}` | una riga di testo (al massimo 4095 byte) più `\n` scritta nella PTY; niente `prompt_id`: il prompt si legge dagli eventi, la risposta è testo libero (`Yes`) |
| `resize {job, rows, cols}` | ammesso da qualunque client autenticato (l'agent non sa chi ha lanciato un job: i job sopravvivono alle connessioni); risposta con le dimensioni nuove |
| `subscribe_events {job?}` / `unsubscribe_events` | la connessione riceve `event` push: `state {job, state}` per i cambi di stato e `raw {job, line}` per le righe di evento che il job scrive su `PORTUALE_EVENT_FD`, tali e quali (i frame delle viste no: per lo schermo c'è `view`). Coda di 64 eventi per connessione: se il client non tiene il passo arriva `lagged` e la sottoscrizione si chiude, il client si risincronizza con `list` e si riabbona |

### 3.2 Finestre di terminale

| Richiesta | Effetto |
|---|---|
| `view {job, anchor: tail \| line N, rows, max_fps}` | apre una vista con id; l'agent manda un frame completo, poi **solo le righe cambiate**, al massimo `max_fps` volte al secondo e **solo se qualcosa è cambiato** |
| `view_move {view, anchor, rows}` | sposta la finestra (scroll nello storico) |
| `view_rate {view, max_fps}` | cambia frequenza (es. scheda in background: 1 fps; vista nascosta: 0 = solo su richiesta) |
| `view_close {view}` | |
| `attach {job}` / `attach_input {data}` / `detach` | modalità raw: la risposta porta dimensioni e schermo corrente (testo formattato), poi `attach_data {data}` (base64) con i byte PTY grezzi e `attach_end {state}` a fine job; un solo scrittore per job, il secondo riceve `busy`. Per shell, `vim` in `dispatch-conf`, `less` |
| `log {job, from_byte, len}` | log grezzo, per download |

Frame: `{view, seq, total_lines, first_line, lines: [(n, riga_codificata)], cursor?, mode: tail|fixed}`.

Effetto sul traffico: un `emerge` che produce 5 MB di output, seguito da un browser a 10 fps con 40 righe visibili, costa al massimo ~40 righe × 10 al secondo, e solo quando cambia qualcosa. Il resto rimane nell'agent.

## 4. Terminale nell'agent

### 4.1 Per ogni job

```
/var/lib/portuale-agent/jobs/<ulid>/
  meta.json        argv, stato, exit, tempi, pty size, chi l'ha lanciato
  pty.raw          byte grezzi della PTY (completo, per download e ricostruzione)
  lines.dat        righe già uscite dallo schermo, codificate (testo + stili)
  lines.idx        indice: numero riga → offset in lines.dat (u64 per riga)
  events.ndjson    eventi strutturati
```

- **Emulatore** (crate `vt100`, D6: almeno 16 colori ANSI): mantiene solo lo **schermo attivo** in memoria (es. 160×48).
- Il job sopravvive al riavvio o al crash dell'agent (deciso 2026-12-03): gira in uno scope systemd proprio, il master della PTY resta nel fd store di systemd e l'agent riavviato ricostruisce l'emulatore da `pty.raw`. Mentre l'agent è giù nessuno legge la PTY e `emerge` si ferma a buffer pieno, come con un terminale congelato.
- Quando una riga esce dall'alto dello schermo viene **congelata**: codificata e aggiunta a `lines.dat`, con offset in `lines.idx`. Lo storico quindi non occupa memoria e l'accesso a una riga qualsiasi è una lettura posizionata, a prescindere dalla dimensione del log.
- Una `view` in coda (`tail`) legge dallo schermo attivo + le ultime righe congelate; una `view` ferma nello storico legge solo da file (le pagine calde restano nella page cache del kernel).
- Programmi a schermo intero (alternate screen: `less`, `vim`) non producono storico: per loro si usa `attach`.

### 4.2 Fan-out e frequenza

- L'agent elabora l'output della PTY appena arriva (l'emulatore è veloce), ma **produce frame per le viste** solo al tick della vista (`1/max_fps`) e solo per le righe segnate come cambiate dal tick precedente.
- Più viste sullo stesso job (più schede, più browser) non costano lettura PTY in più: un solo emulatore, N calcoli di diff.
- Backpressure: se ponte non svuota il socket, l'agent salta i tick intermedi (la vista riceve direttamente lo stato più recente). Mai code illimitate, mai rallentare il processo nella PTY.

### 4.3 Codifica delle righe

Testo UTF-8 + sequenza di intervalli di stile `(inizio, lunghezza, fg, bg, attributi)`; righe senza stile = solo testo. Compatto, facile da trasformare in HTML (`<span>`) lato browser o in ANSI per xterm.js.

## 5. Eventi strutturati (modifica leggera a portuale e sestante)

- Opt-in: l'agent passa `PORTUALE_EVENT_FD=3` (lo lancia lui, nessun `sudo` in mezzo, quindi il fd arriva intatto). Assente ⇒ zero costo e comportamento invariato.
- Una riga JSON per evento:
  - `plan {entries:[…]}` — riuso di `pretend/json.rs::entry_to_json`
  - `pkg_start {n, of, cpv, kind}` — dove si stampa `>>> Emerging (N of M)`
  - `phase {cpv, phase}`, `fetch {cpv, file, bytes, total}` (throttled), `pkg_done {cpv, ok, duration_ms}`
  - `prompt {id, question, choices}` — in `pretend/prompt.rs::ask_yes_no`, prima di leggere stdin
  - `elog {cpv, level, msg}`, `news {unread}`, `file_changed {path}` (sestante, quando modifica `/etc/portage/…`)
- Modulo piccolo condiviso (in `portage-util` o crate minimo), JSON a mano come `pretend/json.rs`. Output testuale invariato ⇒ contract suite pmtest intatto.
- Fallback senza eventi: l'agent riconosce `>>> Emerging (N of M)` nelle righe congelate (best effort).

### 5.1 Avanzamento del piano (bozza, 2026-12-02)

Il calcolo di `emerge -puDN @world` richiede decine di secondi (circa 17 s misurati su un sistema con ~2.100 pacchetti installati) e oggi la UI può mostrare solo una rotella. Si vuole qualcosa **in movimento**, senza appesantire portuale né il trasferimento. Un evento per pacchetto è escluso (migliaia di righe, nessuna informazione in più).

**Contatori monotoni nel resolver, pubblicati a bassa frequenza.**

- Il resolver tiene pochi interi atomici (`Relaxed`, costo di nanosecondi) e un'etichetta di fase:
  - `nodes`: nodi del grafo visitati;
  - `deps`: dipendenze risolte;
  - `restarts`: riavvii di backtracking (il massimo è già noto: `backtrack.max` nel JSON finale);
  - `phase`: `index` (caricamento indici) → `resolve` → `order` (ordinamento di merge).
- Un timer (thread dedicato, ~250 ms) legge i contatori e scrive **una riga** NDJSON sul canale eventi, **solo se qualcosa è cambiato** dal tick precedente:

  ```json
  {"ev":"progress","phase":"resolve","nodes":1240,"deps":3870,"restarts":2,"max_restarts":20,"elapsed_ms":8200}
  ```

  Circa 100 byte × 4 al secondo. Con `PORTUALE_EVENT_FD` assente il timer non parte: costo zero e output testuale invariato (contract suite pmtest intatta).
- Solo `restarts / max_restarts` ha un limite noto e può diventare una barra determinata; `nodes` e `deps` non hanno un totale e si mostrano come numeri che salgono. Niente stime di percentuale inventate.
- Non si usano cicli di CPU: non significano nulla per l'utente e dipendono dalla macchina. Come segnale di vita bastano `elapsed_ms` e, se serve, il tempo di CPU letto da ponte in `/proc/<pid>/stat` (nessuna modifica a portuale).

**Lato ponte.**

- *Senza agent (letture dirette, oggi):* le letture lente (`updates`, anteprima) leggono uno **stream** invece di attendere la fine del processo: ponte passa il fd degli eventi e tiene solo l'**ultimo** `progress` (mai uno storico). Un frammento `GET /fragments/plan-progress` lo mostra con polling HTMX di ~1 s; a piano pronto il frammento viene sostituito dalla tabella. Il timeout di lettura (30 s) resta, ma lo scadere mostra l'ultimo avanzamento invece di un errore generico.
- *Con l'agent:* lo stesso evento passa per `subscribe_events` (§3.1) e arriva via WebSocket; il drawer della coda (§6.3) usa lo stesso componente.
- Interfaccia: "1.240 pacchetti analizzati · 3.870 dipendenze · riavvio 2 di 20 · 8 s", numeri che salgono; la barra compare solo per `restarts`.

**Cautele.**

- I contatori stanno nel punto più caldo del resolver, la parte più delicata di portuale: **misurare prima** il tempo di `emerge -puDN @world` con e senza contatori (confronto su più esecuzioni) e rinunciare ai contatori che costano più dell'1%.
- Il timer non deve mai bloccare il resolver: scrittura non bloccante sul fd; se il lettore è lento si salta il tick.
- Il formato dell'evento si fissa con un test di contratto lato portuale (campi e tipi), non con lo stato interno del resolver.

Lavoro nel repo `portuale`, voce #977: contatori + timer + evento `progress`, misura del costo, test del formato. Lato ponte: lettura in streaming con ultimo evento e frammento `plan-progress`.

## 6. ponte

### 6.1 Protocolli verso il browser — REST + WebSocket, niente GraphQL

| Opzione | Verdetto | Motivo |
|---|---|---|
| **REST/JSON** | ✅ query e comandi | Già implementato; curl-abile; ETag; un solo client. |
| **WebSocket** | ✅ live | Terminale bidirezionale (input, prompt, scroll della finestra). Un WS multiplexato per scheda. |
| SSE | ⚠️ solo compat MVP | Unidirezionale; max 6 connessioni/origine su HTTP/1.1 in chiaro. |
| GraphQL | ❌ | Poche forme di dati fisse, un consumer, subscription comunque su WS. |

Sul WS ponte fa da **adattatore sottile**: inoltra `view`/`view_move`/`view_rate`/`input`/`answer` all'agent e i frame al browser (stesso formato, nessuna ri-codifica). Aggiunge eventi propri: `invalidate {keys}` per la cache delle letture.

La frequenza la decide il browser: scheda visibile e in coda 10–15 fps; scrolling attivo 30 fps; scheda nascosta (`visibilitychange`) 0–1 fps.

### 6.2 Letture e cache

- Sottoprocessi non-root, non crate linkate (stesso motivo di §1.2).
- Cache con chiave = argv normalizzato; invalidazione a eventi: inotify su VDB, `/etc/portage/`, `world`, cache eix, `metadata/timestamp.chk`; fine di un job dell'agent; eventi `file_changed`.
- `emerge -puDN @world --json` (secondi) ricalcolato in background dopo ogni invalidazione, servito `stale-while-revalidate`.

### 6.3 Frontend

- HTMX + askama come oggi (`/discover`, `/installed`, `/updates`, `/queue`, `/config`), stile UniGetUI.
- **Viewer di log** (modalità predefinita): elemento `<ponte-log job="…">` che mostra righe già decodificate come HTML con scroll virtuale — l'altezza dello scroll viene da `total_lines`, il contenuto visibile viene chiesto con `view_move`. Copia/cerca sul testo funzionano nativamente.
- **Terminale interattivo** (attach: shell, `dispatch-conf`, `etc-update`): **xterm.js** + `addon-webgl` + `addon-fit`, vendorizzati same-origin.
- **Cambio profilo** (P36): «Attiva…» in Configurazione → make.conf, pagina di conferma con parent e `make.defaults` che cambiano, job `profile` = `sestante profile set <[repo:]nome>`; solo per i profili elencati e solo con l'agent.
- **Applet che scrivono** (P41): `eix-update -q`, `eclean-*` (anteprima obbligatoria nell'ultima ora prima di cancellare) e `euse -E|-D -p`; job sull'agent, senza agent i bottoni sono disattivati.
- **Librerie rotte** (P21): `/maintenance/revdep` lancia `revdep-rebuild -p --json` sull'agent e poi `emerge --oneshot` sui pacchetti trovati, perché `sestante` non lancia `emerge`.
- **Grafo delle dipendenze** (`/graph`, P49): `<ponte-depgraph>` (`static/depgraph.js`) disegna con Cytoscape.js (vendorizzato) i dati di `GET /api/v1/depgraph` — nodi = pacchetti installati, archi = dipendenze di runtime e post risolte sugli installati (quelle di build e installazione a richiesta, tratteggiate), cluster = `@system`, `@profile`, `@world` con i set statici di `world_sets` (primo set che raggiunge il pacchetto, anche per la sola build) e «senza set»; `/graph/table` è la stessa cosa in tabella, senza JavaScript; `GET /api/v1/depgraph/revision` dice alla pagina aperta che qualcosa è cambiato; panoramica dei cluster, espansione di un cluster, vicinato, percorso «perché è installato», ricerca che evidenzia.
- Prompt `--ask` come bottoni sopra il viewer (evento `prompt` → `answer`).
- Drawer coda sempre visibile con progresso da eventi.
- Un ES module vendorizzato (`ponte.js`) gestisce il WS e traduce `invalidate`/`event` in `htmx.trigger`.

### 6.4 Client remoti

- Registro nominato dei client di `mrg --remote-*` in `PONTE_CLIENTS_FILE` (default `/var/lib/ponte/clients.json`, `StateDirectory=ponte` nell'unità systemd), JSON con versione dello schema (`{"version":1,"clients":[…]}`); file assente = registro vuoto, versione sconosciuta non si sovrascrive.
- Scrittura atomica (`<file>.tmp` + `rename`); ogni scrittura passa da `clients::validate`: nome e agent `[a-z0-9][a-z0-9_-]*`, host senza spazi, percorsi assoluti, `client:`/`server:` per `etc-portage`/`vdb`/`edb`, `ssh_args` senza a capo, intervalli per porta, timeout e scarto d'orologio.
- Nessuna chiave gestita: `key_file` è solo un percorso già presente (o ssh-agent); ponte non legge né copia il contenuto.
- API `/api/v1/clients` e pagine `/clients`, `/clients/new`, `/clients/{name}` (modulo a gruppi Connessione / Posizionamento / Avanzate); nessun comando parte dal modulo del registro, la verifica del client è la riga qui sotto.
- Lotti multi-host (P55): la scelta multipla in `/clients` crea un lotto con un job per host, tutti subito in coda (`batch_id` nei job, `batches/<id>.json` scritto in modo atomico); ogni job ha il proprio argv perché ogni client ha il proprio `etc-portage`, e l'agent esegue un job alla volta, quindi i lotti vanno in sequenza (il parallelismo è P60).
- «Ferma il lotto al primo errore» (spento di default) annulla i job ancora in coda; `/batches/{id}` ha una riga per host con stato e link al job; dopo un riavvio i job non sono più in memoria e il lotto risulta «interrotto», in attesa di «Riprendi gli host rimasti» (proposta di S12, da confermare).
- Diagnosi degli errori remoti (P58): `src/remote_diag.rs` riconosce nel log le otto cause note (rc 255, host-key cambiata, orologio, ROOT non scrivibile, architettura, directory del binario, ledger, unità fallita) e la pagina del job e quella del lotto mostrano causa e rimedio sopra il log; solo testo, gli eventi `remote_*` aspettano portuale #1027.
- Più agent (P60): `PONTE_AGENTS` elenca altri agent accanto al `default` della serie `PONTE_AGENT_*` (nome, socket o TLS con CA, certificato e chiave propri); i job di agent diversi girano in parallelo e quelli dello stesso agent in sequenza, e coda, dock e sidebar mostrano il nome dell'agent.
- Verifica di un client (P53): `POST /clients/{nome}/check` accoda un job `client-check` con `mrg --remote-hostname=…` senza atomi (non scrive nulla sul client); l'esito si legge dal testo del log e dal codice (255 = irraggiungibile, 0 con `>>> Remote preflight …: ok`) e si registra in `last_check` a fine job e a ogni resa di `/clients`; badge verde/giallo/rosso/grigio con il motivo, «scaduto» oltre `PONTE_CLIENT_CHECK_MAX_AGE` (default 24 h) e contatore «Client da verificare» in sidebar.
- «Installa su…» (P54): blocco `<details>` nelle pagine Pacchetto (e quindi da Scopri) con il `POST /batches` di P55, avviso «solo pacchetti binari» e nota che `--pretend` resta locale; in coda e nel dock il badge del client e il filtro `?dest=<nome>|_local` (nome ignoto = elenco vuoto con 200).
- Ledger lato server (P57): `PONTE_PKGDIR` e `<PKGDIR>/remote-ledger/<hostname>` (host con tutto ciò che non è alfanumerico, `.`, `-`, `_` sostituito da `_`), ultime 50 righe `<ts> <repo> <commit> <cpv>` in una tabella di sola lettura in `/clients/{nome}`; senza `PONTE_PKGDIR` o senza file è un messaggio, non un errore.
- Anteprima di un aggiornamento (P62): `/updates?dest=<client>` accoda un job `client-preview` con `mrg --pretend` e gli stessi argomenti dell'installazione (solo atomi, `--keep-going`); il piano è letto dal testo del log (`src/client_preview.rs`), perché l'agent non ammette `--json` per `mrg`.
- Installati di un client (P59): `/installed?client=<nome>` legge `--remote-list-installed` (senza `--getbinpkgonly`), con cache `<stato>/client-installed/<nome>.json` e TTL `PONTE_CLIENT_INSTALLED_TTL` (default 1 h): i dati vecchi si mostrano subito, un job `client-installed` li aggiorna, la ricerca è per sottostringa sul `cpv` e un job fallito mostra la diagnosi `remote_diag` sopra i dati vecchi; la pagina locale resta identica.

## 7. Struttura del codice

Repo `ponte` (crate singolo):

```
src/
  main.rs config.rs                 PONTE_* env
  http/    pages.rs api.rs ws.rs openapi.rs
  agent/   client.rs proto.rs        client del socket dell'agent (proto condiviso, vedi sotto)
  backend/ portuale.rs sestante.rs cache.rs watch.rs   letture non-root
  validate.rs
templates/ static/ (htmx, xterm.js, ponte.js, ponte-log)
```

Repo `portuale`:

```
crates/portuale-agent/      binario root: socket, allowlist, jobs, PTY, emulatore, linee, eventi
crates/portuale-agent-proto/ tipi del protocollo (serde) — dipendenza anche di ponte (path dipendente dal repo sorella; ponte segue il pavimento Rust di portuale, oggi 1.98.1)
crates/<parser emerge>/      tabella e parser delle opzioni di emerge, usato da portuale e dal proto (#981)
crates/portage-util/ (o crate minimo)  writer eventi PORTUALE_EVENT_FD
systemd: portuale-agent.socket + portuale-agent.service
```

Rinomine in ponte: `banchina-daemon` → `ponte-daemon` (fatto; il binario diventerà `ponte`), `BANCHINA_*` → `PONTE_*` (fatto), `banchina.service` → `ponte.service` (fatto; resta da passare a `User=ponte`).

## 8. Roadmap a fette

1. **ponte rinominato e non-root**: letture invariate, scritture disattivate (UI in sola lettura). Base pulita.
2. **portuale-agent v0** (repo portuale, #976, piano `LLM/02.976-portuale-agent-v0.opus.md`): socket, allowlist, `run`/`list`/`get`/`cancel`, PTY, `pty.raw`, emulatore + `lines.dat/idx`, `view` con diff e `max_fps`. Probe: `emerge` reale; aprire una vista a metà di un log da 5 MB e di uno sintetico da 500 MB in < 50 ms. La fetta di `validate_argv` aspetta il parser condiviso (#981).
3. **ponte ⇄ agent**: install/remove/update/depclean/sync/world via agent; `<ponte-log>` con scroll virtuale; frequenza legata alla visibilità della scheda; campo "Argomenti extra" con `validate_argv` condiviso (§2.1) e test sui casi di rifiuto (metacaratteri, opzioni di altra classe, `--root`, assegnazioni d'ambiente).
4. **Eventi** `PORTUALE_EVENT_FD` in portuale + progresso nel drawer + prompt `--ask` con bottoni.
   - 4b. **Avanzamento del piano** (§5.1; portuale #977, piano `LLM/02.977-resolver-progress-event.opus.md`): evento `progress` con contatori del resolver; ponte legge lo stream delle letture lente e mostra il frammento `plan-progress`. Misura del costo prima di tenerlo.
5. **Cache letture + `invalidate`** (fatto per il piano di `/updates`, `src/cache.rs`; l'invalidazione è un polling di mtime ogni 2 s, non inotify; il resto delle letture è P17).
6. **Applet sestante che scrivono**, uno alla volta: `euse -p` (USE per pacchetto), `eix-update`, `eclean`; poi `attach` + xterm.js per `dispatch-conf`/`etc-update`.
7. **Shell root** (attach) dietro `--allow-root-shell`.
8. **catalyst** (job lunghi, multi-fase: eventi per fase).
9. (da misurare) cache di metadati residente per accelerare il pretend.

## 9. Decisioni

| # | Tema | Esito |
|---|---|---|
| D1 | Ruolo banchina | ✅ eliminato: `ponte` unico server web, non-root |
| D2 | Frontend | ✅ HTMX + isole JS (viewer righe + xterm.js solo per attach) |
| D3 | Eventi da portuale/sestante | ✅ canale opt-in su fd |
| D4 | Shell root nel browser | ✅ sì, dietro il flag `--allow-root-shell` nella unit systemd dell'agent |
| D5 | Elevazione | ✅ `portuale-agent` root socket-activated, processo nuovo per comando |
| D5b | Chi tiene il terminale | ✅ l'agent (PTY, log, emulatore, indice righe); ponte chiede finestre |
| D5c | sestante | ✅ prima applet in sola lettura, poi quelle che scrivono |
| D6 | Emulatore nell'agent | ✅ `vt100` (o equivalente xterm): requisito minimo 16 colori ANSI + attributi base (bold, underline, reverse); 256/truecolor non richiesti |
| D7 | Concorrenza job | ✅ per ora un job alla volta nell'agent (coda unica FIFO). Code per classe scartate: non coprono casi reali come due `eix` insieme; si rivaluterà un modello di lock per risorsa |
| D8 | Argomenti liberi | ✅ ammessi, divisi in token senza shell e validati per applet e opzione da `validate_argv` condiviso tra ponte e agent; l'agent rivalida sempre |
| D9 | Avanzamento del piano | ✅ (2026-12-03) contatori in una piccola struct di `portage-util` passata nel `ResolveCtx` (se gli atomici condivisi costano: contatori per thread sommati dal timer) + evento `progress` a ~4 Hz solo se cambiato, **solo sul fd** `PORTUALE_EVENT_FD`; niente eventi per pacchetto, niente cicli di CPU. Resta subordinato alla misura (S0 di portuale #977: istruzioni `perf stat -e instructions:u` ≤ 1%, tempo riportato). Anche un `emerge` reale scrive l'evento se la variabile c'è; portuale la toglie dall'ambiente e chiude il fd nei figli, così non arriva alle fasi né a `environment.bz2`. La copia nella fotografia `FEATURES=observability`, scritta come utente `portage`, è portuale #978 |
| D10 | ponte in un altro container | 🟡 da tenere possibile (2026-12-03): il protocollo ponte ⇄ agent non dipende dal socket Unix e l'autorizzazione è uno strato separato; v0 usa solo il socket Unix, il trasporto di rete (TCP + mTLS o token) è portuale #979 |

| D11 | Annullamento e riavvio dell'agent | ✅ (2026-12-03, review di portuale) `cancel` = solo `^C`; il job sopravvive al riavvio dell'agent (scope proprio + fd store, stato `orphaned` se il fd è perso); un `^C` a metà merge che lascia il pacchetto a metà è portuale #980 |
| D12 | Opzioni di `emerge` | ✅ (2026-12-03) parser condiviso portuale/proto (#981); l'agent aggiunge `--ignore-default-opts`, l'anteprima di ponte farà lo stesso; percorsi come posizionali sempre rifiutati |

Minori aperti: retention dei job; formato esatto di `lines.dat`; fps predefiniti; `dispatch-conf` via attach o UI diff dedicata.
