# Piano: client remoti, seconda parte (P53, P54, P57, P59), eseguito da opencode

Status: PROPOSTO (2026-12-09). Nessuna fetta eseguita.

Seguito di `LLM/plans/2026-12-08-client-remoti-opencode.md`: stessi modelli, stessi agenti (`ponte-impl`, `ponte-ro`), stesso driver (`LLM/opencode/run-slice.sh`), stesso gate (`LLM/tools/gate.sh`). Le regole del §1, i ruoli del §2, il ciclo del §3 e la checklist del revisore (§3.1) di quel piano valgono invariati; qui si dice solo ciò che cambia. **Novità: il §3.3, la verifica che nessun giro entri in loop** (opencode si è incastrato due volte nel piano precedente).

## 0. Cosa si fa e perché adesso

Portuale ha chiuso il 2026-12-08/09 i numeri #1022–#1028. Le voci di ponte che aspettavano solo quelli sono ora libere:

| Onda | Voce | Cosa | Sbloccata da |
|---|---|---|---|
| 2A | P57 | sezione «Ledger» (lato server) in `/clients/{nome}` | #1023 (50 righe) |
| 2B | P53 | pulsante «Verifica», esito nel registro, badge, «scaduto», contatore | #1022 (classe `mrg`), #1024 (codice 255, una riga per controllo) |
| 2C | P54 | «Installa su…» nelle pagine Pacchetto; badge e filtro per destinazione in coda e dock | #1022 |
| 2D | P59 | «Installati» di un client, in cache | #1025 (`--remote-list-installed`) |
| chiusura | P56 | chiusa (l'esecuzione c'è, l'anteprima finta c'è); la fonte vera diventa P62 | P54 |

Cosa il piano **non** fa, e perché:

- **P56, fonte vera dell'anteprima**: aspetta portuale #1021 (ancora OPEN) e l'ammissione di `--pretend` nella classe `mrg`; diventa **P62**.
- **Ledger del lato client e confronto in un job fallito per mismatch** (parte di P57): richiede ssh dal server di ponte; diventa **P63**.
- **Installati: confronto col piano e azioni «Aggiorna»/«Rimuovi»** (parte di P59): diventa **P64**.
- **P36, P41, P18, P47**: portuale non ha ancora né l'applet `sestante profile`, né `euse`/`eix-update`/`eclean-*` nell'allowlist, né le correzioni di `revdep-rebuild` e della radice di `dispatch-conf`. Restano BLOCCATE.
- **P21**: la metà `--getbinpkg`/`-g`/`-G` è già in allowlist; resta `revdep-rebuild` senza `-p`. La fetta CZ riduce la voce.
- **P15**: la fetta CZ ne aggiorna lo stato (`input`, `attach`, `subscribe_events`, allowlist su file esistono ora); le fette per ciascuno si decidono a parte.
- **P48, P50, P61**: come nel piano precedente (agent vero e browser, giudizio visivo, decisione del proprietario).

Fatti verificati su portuale il 2026-12-09 che le fette danno per certi (stanno in `LLM/opencode/context.md`):

- l'agent ammette `mrg` ma **non** `--json` né `--pretend`: la verifica legge quindi il **testo** del preflight e il codice di uscita (255 = irraggiungibile, 1 = controllo fallito, 0 = ok);
- `--remote-list-installed` stampa un solo array JSON e non vuole `--getbinpkgonly`;
- il ledger sta in `<PKGDIR>/remote-ledger/<hostname>`; ponte non conosce `PKGDIR`, quindi serve `PONTE_PKGDIR` (T01).

## 1. Regole

Quelle del piano precedente, più:

1. **Catalogo inglese nella stessa fetta.** `tests/i18n.rs` (`catalogue_matches_the_keys_used_in_the_code`) fa fallire `cargo test` se un testo nuovo non ha la voce inglese; nel piano precedente questo ha costretto a quattro correzioni di «Tocca». Qui ogni fetta M che aggiunge testo include `i18n/en.ftl` e `i18n/parts/<fetta>.json` in «Tocca» e fa da sola la procedura del catalogo (descritta in `context.md`). Non ci sono più fette di solo catalogo. Le fette M si lanciano con `GATE_SKIP_I18N=0`.
2. **Elenco «Tocca» largo il giusto.** Ogni fetta elenca anche i file di vista (`src/templates.rs`, `src/pages_ops.rs`) quando serve passare un campo ai template: le correzioni «Tocca include…» del piano precedente erano tutte di questo tipo.
3. **Nessuna nuova dipendenza**, nessun cambiamento ai test esistenti, nessuna scrittura in `../portuale` (come prima).
4. Le voci di backlog le chiude solo CZ; i numeri nuovi sono P62, P63, P64 (ultimo usato oggi: P61).

## 2. Ordine, rami, modelli

Una fetta alla volta, mai due `cargo` insieme. Tutte le fette di codice sono **[M]** (muse implementa, flash rivede): sono logica, pagine e test; le fette di chiusura sono **[F]**. Se per due fette di fila muse sbaglia nello stesso modo (stessa famiglia di errore nel rapporto del revisore), passa la terza a **[F]** cambiando la lettera in `order.txt`: non serve altro, il driver funziona uguale.

| Ordine | Fetta | Onda / ramo | Voce | Cosa | Tipo |
|---|---|---|---|---|---|
| 1 | T01 | 2A `opencode/onda-2a` (da main) | P57 | `Config.pkgdir`, `src/ledger.rs` | M |
| 2 | T02 | 2A | P57 | sezione Ledger in `/clients/{nome}` | M |
| 3 | T10 | 2B `opencode/onda-2b` (da onda-2a) | P53 | `src/client_check.rs`: lettura del log, stati, scadenza | M |
| 4 | T11 | 2B | P53 | `POST /clients/{nome}/check`, registrazione dell'esito, gancio di fine job | M |
| 5 | T12 | 2B | P53 | badge, «scaduto», contatore nella sidebar | M |
| 6 | T20 | 2C `opencode/onda-2c` (da onda-2b) | P54 | «Installa su…» nelle pagine Pacchetto | M |
| 7 | T21 | 2C | P54 | badge del client e filtro in coda e dock | M |
| 8 | T30 | 2D `opencode/onda-2d` (da onda-2c) | P59 | `src/client_installed.rs`, `list_installed_argv`, cache | M |
| 9 | T31 | 2D | P59 | `/installed?client=…` | M |
| 10 | CZ | 2D | P53 P54 P56 P57 P59 P21 P15 | chiusure e nuove voci P62–P64 | F |
| 11 | TZ | 2D | — | controllo finale del backlog | F |

Dopo TZ: revisione dell'intero diff a mano (come SZ2 nel piano precedente) e solo allora fusione in `main`.

### Come si lancia

```bash
cd /home/vivo/repo/PORTUALE/ponte
git switch main && git status --short            # pulito; il piano, le fette e il driver sono già committati
git switch -c opencode/onda-2a
GATE_SKIP_I18N=0 LLM/opencode/run-slice.sh T01 M  # poi T02, e così via; l'onda successiva parte dal ramo precedente
```

Le fette F si lanciano senza `GATE_SKIP_I18N`. Il codice di uscita dice cosa è successo (vedi §3.3); `0` è l'unico che permette di passare alla fetta dopo. L'uscita completa di ogni giro sta in `/tmp/opencode/<fetta>/` (`impl<N>.txt`, `gate<N>.txt`, `rev<N>.txt`).

## 3. Il ciclo

Quello del piano precedente (§3): implementa → gate → file consentiti → revisione con l'altro modello (≥ 5 citazioni `file:riga`, `VERDETTO: PASS`) → commit del driver, fino a 4 giri, contesto fresco a ogni giro. Il commit lo fa il driver.

### 3.3 Verifica anti-loop (nuova)

I due incastri del piano precedente erano di due tipi: un `opencode run` che ripete all'infinito lo stesso comando o la stessa lettura (S20 giro 3: lo stesso `cargo check` 17 volte e 28 modifiche allo stesso file), e un ciclo di giri che non converge. Ogni controllo qui sotto è nel driver e ha un **codice di uscita proprio**, così chi lancia sa cosa è successo senza leggere i log.

**A. Dentro un singolo `opencode run`** (`run_oc` in `run-slice.sh`): il comando gira in un gruppo di processi suo e il driver lo guarda ogni 15 s (`POLL`):

| Controllo | Soglia | Cosa fa il driver |
|---|---|---|
| Righe ripetute (`LLM/opencode/loopcheck.py`) | la stessa riga di lettura/ricerca/comando ≥ 12 volte; la stessa riga di modifica ≥ 40; ≤ 3 righe di strumento distinte nelle ultime 30; la stessa riga di testo ≥ 6 volte di fila | interrompe il giro |
| Stallo | nessuna riga nuova di uscita per 600 s (`STALL_MAX`) | interrompe il giro |
| Tempo | 1800 s per un singolo run (`RUN_MAX`) | interrompe il giro |

Le soglie sono state tarate sulle 87 uscite vere in `/tmp/opencode`: la regola delle righe ripetute scatta **solo** su `S20/impl3.txt` (lo stesso `cargo check` per 17 volte) e su nessun altro giro riuscito; il massimo legittimo osservato per un comando ripetuto è 5, per una modifica allo stesso file 28.

L'interruzione manda SIGTERM all'intero gruppo (quindi anche a `cargo` e ai suoi figli) e, solo se dopo 30 s è ancora vivo, SIGKILL: si tratta di un processo di opencode, non di un job di ponte, quindi la regola «mai SIGKILL sui job» non lo riguarda.

**B. Tra i giri**:

| Controllo | Uscita | Significato |
|---|---|---|
| Un giro interrotto da A: il giro successivo riparte dai file nell'albero con il messaggio «eri in un ciclo: <regola>; non ripetere lo stesso comando, cambia approccio o rispondi BLOCKED» | — | primo loop = una seconda possibilità |
| Due giri interrotti di fila (implementatore o revisore) | **5** | si ferma la fetta |
| Giro N > 1 che lascia l'albero identico al giro N−1 (hash di `git diff HEAD` più i file nuovi) | **6** | il modello non ha cambiato nulla nonostante il rapporto |
| Stessa uscita del gate due volte (già c'era) | **3** | nessun progresso sul gate |
| Stessa revisione due volte (ultime 30 righe identiche) | **7** | nessun progresso sulla revisione |
| Tempo totale della fetta oltre 7200 s (`SLICE_MAX`) | **8** | tetto assoluto |
| Gate oltre 1800 s | — | `timeout` sul gate; conta come gate fallito |
| `NEEDS_CONTEXT`/`BLOCKED` (già c'era) | **4** | la fetta ha un problema da sistemare a mano |
| 4 giri senza PASS (già c'era) | **1** | |

**C. Prove del meccanismo** (fatte il 2026-12-09, repository di prova fuori da ponte, `opencode` finto sul `PATH`): un finto `opencode` che ripete `→ Read src/a.rs` fa uscire il driver con **5** dopo due giri interrotti; uno che tace fa uscire con **5** («nessuna riga nuova da 5s», con `STALL_MAX=5`); uno che scrive un file e non lo cambia più fa uscire con **6** al secondo giro; dopo ogni prova non restano processi `opencode`. `loopcheck.py` su tutte le uscite storiche: scatta solo su S20 giro 3.

**D. Cosa fare quando il driver si ferma** (nessun ripristino automatico: l'albero resta com'è):

- **5, 6, 7**: leggi `/tmp/opencode/<fetta>/impl<N>.txt` o `rev<N>.txt` (le ultime 60 righe), decidi: se la fetta è troppo grande o ambigua, spezzala o correggi «Leggi»/«Tocca» nel file della fetta (come le correzioni `fix(Snn)` del piano precedente) e rilancia; se il modello sbaglia sempre allo stesso punto, cambia la lettera M/F in `order.txt`. `git status` mostra il lavoro lasciato a metà: o lo tieni (il giro successivo riparte da lì) o lo scarti con `git checkout -- . && git clean -fd -- src tests templates i18n` (dopo aver controllato `git status`).
- **8**: come sopra, ma di solito segnala una fetta troppo grossa.

Ogni uscita 5/6/7/8 va annotata nel messaggio del commit della fetta riuscita («<N> loop, <causa>») o, se la fetta si abbandona, in `LLM/backlog-P<voce>.md`: serve a tarare le soglie al prossimo piano.

## 4. Fette

Ogni fetta è un file `LLM/opencode/slices/<id>.md` con Leggi, Tocca, comportamento, test per nome e (per le M) una riga «Sabotaggio:» per la mutazione guidata del revisore. Il testo completo è nei file; qui sotto il riassunto di cosa fa ciascuna e il punto delicato.

**T01 — `Config.pkgdir` e `src/ledger.rs`** (P57). `PONTE_PKGDIR` opzionale; `parse_ledger` (quattro campi, righe illeggibili saltate, ultime 50), `sanitize_hostname` identica a quella di portuale, `ledger_file`, `read_server_ledger` con quattro esiti (`NotConfigured`, `Missing`, `Unreadable`, `Lines`). Delicato: il nome del file usa l'**host** del client (`--remote-hostname`), non il nome del registro.

**T02 — sezione Ledger** (P57). Solo nella pagina di modifica; tabella più recente prima; i tre stati senza dati sono messaggi con pagina 200; ogni cella escapata.

**T10 — `src/client_check.rs`** (P53). `parse_preflight` sul testo del log (ANSI e `\r` tolti): 255 irraggiungibile; ok solo con codice 0 **e** riga `>>> Remote preflight H: ok`; la riga `fail` di un controllo solo-avviso (`vdb-present`) non rende l'esito negativo. Stati `Never/Ok/Stale/Failed`, scadenza (default 24 h, `PONTE_CLIENT_CHECK_MAX_AGE`). Delicato: non usare `--json` (l'agent lo rifiuta).

**T11 — avvio e registrazione** (P53). `POST /clients/{nome}/check` crea un job `client-check` (non due se ce n'è uno attivo); `record_finished` salva `LastCheck` quando il job finisce, idempotente, ignorando i job annullati; si richiama nel gancio di fine job **e** a ogni resa di `/clients`, così un riavvio di ponte non perde l'esito. Delicato: `AppState::new` ha **un solo** gancio di fine job e oggi lo scrive prima di aprire il registro dei client; la fetta deve riordinare, non aggiungere un secondo gancio (il secondo cancellerebbe il primo).

**T12 — badge e contatore** (P53). Verde/giallo/rosso/grigio, motivo visibile nel fallimento, «Client da verificare: N» nella sidebar (assente senza client). I testi già esistenti non cambiano.

**T20 — «Installa su…»** (P54). Blocco `<details>` nelle due pagine del pacchetto solo se esistono client; il modulo usa il `POST /batches` già fatto; l'HTML senza client resta identico byte per byte; avviso «solo pacchetti binari» e nota che `--pretend` resta locale.

**T21 — destinazione in coda e dock** (P54). Badge del client, filtro `?dest=<nome>|_local`, nome ignoto = elenco vuoto con 200.

**T30 — `src/client_installed.rs`** (P59). `list_installed_argv` (senza `--getbinpkgonly`), `parse_listing` (prende la riga `[…]` anche dopo rumore), cache atomica `<stato>/client-installed/<nome>.json`, TTL (default 1 h, `PONTE_CLIENT_INSTALLED_TTL`).

**T31 — pagina `/installed?client=…`** (P59). Stale-while-revalidate: i dati vecchi si mostrano subito e un job di lettura parte se manca lo snapshot o è scaduto e non ce n'è già uno; ricerca per sottostringa sul `cpv`; job fallito = diagnosi (`remote_diag`) più dati vecchi. La pagina locale `/installed` resta identica.

**CZ — chiusure** (F). P53, P54, P56, P57, P59 DONE; nuove P62 (anteprima vera, BLOCCATA #1021), P63 (ledger lato client), P64 (installati: confronto e azioni); P21 ridotta; P15 aggiornata; `architecture.md`.

**TZ — controllo finale** (F). Solo verifica.

## 5. Cosa NON viene provato da questo piano (da dire nel rapporto finale)

- Nessuna prova con un **agent vero** e un client vero: tutti i test usano lo stub di `portuale` dei test esistenti (`tests/frontend_remote_diag.rs`). Il formato del preflight e dell'array di `--remote-list-installed` è quello della documentazione e dei test di portuale al 2026-12-09, non un'esecuzione. Resta in **P48**: un `mrg --remote-transport=local` su un agent vero per le tre cose (verifica, installazione, lista).
- Nessun controllo visivo in un browser (badge, `<details>`, tabelle): i test controllano l'HTML, non l'aspetto.
- Il comportamento sotto carico (molti client, `/installed` di un client con migliaia di pacchetti) non è misurato: la tabella non ha paginazione. Se serve, nuova voce.
- Le soglie anti-loop sono tarate su ciò che si è visto finora; un modo nuovo di incastrarsi può sfuggire al controllo A ma verrà preso da stallo, tempo (1800 s) o tetto totale (7200 s).
- Il gancio di fine job che registra la verifica non è provato con un riavvio di ponte a metà verifica (la registrazione a ogni resa di `/clients` lo copre, ma non c'è un test di riavvio).
