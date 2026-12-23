# P36 — cambio profilo (bloccata: applet `sestante profile` da chiedere a portuale)

Status: DONE 2026-12-23.

Decisione del proprietario, 2026-12-07: reimplementare solo il modulo `profile`
di eselect come applet di sestante; `eselect` resta un programma esterno e nessun
altro modulo o lanciatore di plugin viene riprodotto.

Richiesta registrata in `portuale` come #1120 (2026-12-22, commit `0be3e1c4`, ramo `backlog/open-1222`); implementata sul ramo il
2026-12-23 (avviso della sessione portuale), non in `main`: `show`, `list`,
`set <N|[repo:]nome>`; `set` chiede `--allow-root-shell`; `--force`, `--brief`,
`--json` rifiutati dall'agent (`--brief` si può chiedere; a ponte non serve,
legge `profiles.desc` da sé).

Verificato il 2026-12-07: nessun `profile` in `portuale/crates/sestante/src/applets`
e nessuna voce in `portuale-agent/src/auth.rs` / `validate.rs`.

## Richiesta per portuale: `sestante profile`

Sorgente di riferimento: `/usr/share/eselect/modules/profile.eselect`
(app-admin/eselect, azioni `show`, `list`, `set`; non esiste `remove`).

Azioni:
- `profile show`: il profilo attivo come `[repo:]nome` (il repo di default
  `gentoo` si omette), `(unset)` se manca il symlink.
- `profile list`: i profili validi per l'architettura, uno per riga,
  numerati, con lo stato di `profiles.desc` (`stable|dev|exp`) e il marcatore
  del profilo attivo; ordine: repo `gentoo` per primo, poi alfabetico, dentro
  il repo l'ordine di `profiles.desc`. Vale anche `--brief`.
- `profile set [--force] <N|[repo:]nome>`: riscrive il symlink.

Comportamento da riprodurre (dal modulo):
- Posizione del symlink: `${PORTAGE_CONFIGROOT:-$EROOT}/etc/portage/make.profile`;
  se esiste solo il vecchio `/etc/make.profile` si usa quello, con avviso di
  posizione deprecata; se esistono entrambi vale il nuovo, con avviso.
- Se `make.profile` esiste e non è un symlink: errore (non si sovrascrive).
- Repository da `repos.conf` (come `portageq get_repos` / `get_repo_path`),
  profili da `<repo>/profiles/profiles.desc`: righe `<arch> <profilo> <stato>`
  con `<arch>` uguale all'architettura corrente.
- `set <N>`: numero dalla stessa lista di `list`; fuori intervallo = errore;
  `exp` dà un avviso «Profile … is experimental».
- `set <nome>`: repo di default se manca `repo:`; il nome deve comparire in
  `profiles.desc` per l'architettura corrente (altrimenti «… is not a valid
  profile for <arch>»); la directory `<repo>/profiles/<nome>` deve esistere.
- Profilo con file `deprecated`: avviso e, se la prima riga lo indica,
  «Recommending upgrade to …».
- Il vecchio symlink si rimuove prima di cercare i target solo se è un
  symlink; il nuovo è **relativo** (da `etc/portage` al repo, poi
  `profiles/<nome>`).
- Dopo la scrittura, se il percorso risolto è fuori da `EROOT` e non c'è
  `--force`: avviso «Strange path».
- Codici di uscita: 0 se ok, diverso da 0 con il messaggio su stderr.

## Richiesta per l'allowlist dell'agent

- Ammettere solo `<EPREFIX>/usr/bin/sestante profile set <bersaglio>` (e, se si
  vuole, `show`/`list`, che sono letture).
- `<bersaglio>`: un numero (`^[0-9]+$`) oppure `[repo:]nome` con
  `repo = [A-Za-z0-9_-]+` e `nome = [A-Za-z0-9][A-Za-z0-9_./+-]*` senza `..`
  e senza `/` iniziale.
- **`--force` rifiutato**: serve a scrivere percorsi qualsiasi; il controllo di
  `profiles.desc` è proprio ciò che limita la scrittura root a profili veri.
- Un solo argomento dopo `set`; nessun altro flag.
- **Decisione del proprietario (2026-12-07): `profile set` richiede
  `--allow-root-shell`**, come `dispatch-conf` e `etc-update` (#1016): senza il
  flag l'agent rifiuta con il motivo `REASON_NEEDS_ROOT_SHELL`. Vale per `set`;
  `show` e `list` sono letture e non lo richiedono.
- Test «pin» in `allowlist_pins.rs` per ogni argomento rifiutato.

## Cosa farà ponte, quando l'applet esiste

- Pagina Configurazione → Profilo: elenco da `profiles.desc` (letto da ponte,
  senza esecuzione, come P33), profilo attivo evidenziato, `exp` e `deprecated`
  segnalati; ponte usa nomi `[repo:]nome`, mai numeri.
- «Cambia profilo»: conferma con l'elenco di ciò che cambia (catena dei parent
  e `make.defaults`), poi job `kind=update` su `sestante profile set <nome>`
  sull'agent; a job concluso la cache di configurazione si ricarica (il
  watcher vede già `make.profile`).
- Senza agent, con l'applet non ammesso o con l'agent avviato senza
  `--allow-root-shell`: la pagina resta in sola lettura e mostra il motivo
  dato dall'agent («program not allowed» o quello di `REASON_NEEDS_ROOT_SHELL`),
  con l'indicazione di avviare l'agent con `--allow-root-shell`, come la pagina
  Terminale per `dispatch-conf`.
- Test con agent finto (accetta/rifiuta) e prova su un agent vero con un
  prefisso di prova (mai sul `make.profile` del sistema senza consenso).

## Fatto (2026-12-23)

- Configurazione → make.conf: «Attiva…» per ogni profilo elencato e non attivo;
  il bersaglio è `nome` per `gentoo`, altrimenti `repo:nome` (`repo_name`).
- `GET /config/profile?set=…`: strati aggiunti e tolti, differenze delle
  variabili incrementali (con `use.mask`/`use.force`), `exp` e `deprecated`.
- `POST /config/profile`: solo un profilo dell'elenco, solo con l'agent
  (altrimenti 409), job `kind=profile`.
- Non provato: agent vero con `--allow-root-shell` (e il rifiuto senza);
  lasciato a P48.
