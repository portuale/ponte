# P41 — applet che scrivono (bloccata dalla allowlist dell'agent)

Status: OPEN (portuale #1121 e #1141 in `main`; dipende da P38, fatto; `main` di portuale `981eeaebc`, 2026-12-23).

Richiesta registrata in `portuale` come #1121 (2026-12-22, commit `0be3e1c4`, ramo `backlog/open-1222`); non implementata.
Il proprietario accetta i rischi di `euse` ed `eclean` eseguiti come root (2026-12-22).

Verificato il 2026-12-07 in `portuale/crates/portuale-agent-proto/src/validate.rs`
(`validate_argv`, applet ammessi: `emerge`, `revdep-rebuild`, `qcheck`,
`dispatch-conf`, `etc-update`) e `portuale-agent/src/auth.rs` (`split_program`).
`euse`, `eix-update`, `eclean` non compaiono: una `run` con
`<EPREFIX>/usr/bin/sestante euse ...` torna «program not allowed».

Cosa ponte farebbe, una volta ammessi (stesso schema di P38/P40: job `kind`
non `tool`, quindi sull'agent):
- `euse -E|-D|-R|-P -p <pacchetto> <flag...>` dalla pagina Pacchetto e dalla
  scheda USE di Configurazione, al posto della modifica diretta di
  `package.use` (che un ponte non-root non può scrivere). Le opzioni `-i -I -a
  -g -l` sono letture e restano in ponte.
- `eix-update` dal pulsante «Aggiorna indice» di Scopri (oggi disattivato).
- `eclean-pkg -p` / `eclean-dist -p` (anteprima), poi senza `-p`, da Strumenti.

Proposta per portuale (uno applet alla volta, nell'ordine di architecture §2):
1. `euse` solo con `-E -D -R -P`, `-p <atomo>` e `--pretend`, flag USE
   validati (`[a-z0-9][a-z0-9+_@-]*`, con un solo `-` iniziale per il `-flag`),
   niente `make.conf` globale da ponte se si vuole restringere (senza `-p`
   euse scrive `make.conf`).
2. `eix-update` con `-q`; `-o FILE` rifiutato (scrive dove vuole).
3. `eclean-*` con `-p -d -n -t -s -e -q`; `-e FILE` rifiutato o limitato,
   perché legge un file arbitrario come root; senza `-p` cancella file.

Rischi da decidere dal proprietario: `euse` e `eclean` modificano o cancellano
come root; `-e FILE`/`-o FILE` prendono percorsi. Il file allowlist
dell'agent può solo restringere: l'allargamento va fatto nella allowlist
incorporata, con i test «pin» di `allowlist_pins.rs`.

## Grammatica ammessa (portuale `e58815849`, 2026-12-23)

Ramo `backlog/open-1222`, non in `main`. Fonte:
`portuale-agent-proto/src/validate/write_applets.rs`. Sostituisce la proposta
qui sopra dove differiscono. Ogni parola intera: niente opzioni raggruppate,
niente `--opzione=valore`.

- `euse`: esattamente un modo (`-E -D -R -P`), esattamente un `-p <atomo>`, almeno
  un flag `[a-z0-9][a-z0-9+_@-]*`; `--pretend` ammesso. Niente `-flag` (per
  disabilitare: `-D`), niente flag con maiuscole (portuale #1142).
- `eix-update`: solo `-q`.
- `eclean-pkg`: `-p -d -n -t <N[ymwdh]> -q`.
- `eclean-dist`: le stesse più `-s <N[GMKB]>` e `-f`.
- `-e` e `-o` rifiutati. Senza `-p` gli `eclean` cancellano e, non leggendo
  `/etc/eclean/*.exclude` (portuale #1141), un job non può escludere nulla:
  ponte non offre la cancellazione vera.

Aggiornamento 2026-12-23: #1141 fatta sul ramo (`5e7698b15`, `f14d8b8f5`), non
in `main`: `eclean-*` leggono `/etc/eclean/*.exclude` e `-d` tiene i distfile
dei pacchetti installati. Dopo il merge la cancellazione si può offrire, con
l'anteprima obbligatoria prima. Residuo #1147: su questo host `eclean-dist`
rifiuta di girare finché `buildovl` non ha la cache md5
(`egencache --update --repo buildovl`, azione del proprietario); ponte deve
mostrare il messaggio d'errore del job così com'è.
