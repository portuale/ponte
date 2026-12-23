# P41 — applet che scrivono (bloccata dalla allowlist dell'agent)

Status: DONE 2026-12-23.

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

## Grammatica ammessa (portuale `981eeaebc`)

Fonte: `portuale-agent-proto/src/validate/write_applets.rs`; il test
`every_command_passes_the_agent_allowlist` (`src/maintenance.rs`) la verifica.

## Fatto (2026-12-23)

- `src/maintenance.rs`, tutto solo con l'agent (altrimenti 409), job
  `index`, `eclean`, `euse`.
- «Aggiorna indice» in Scopri e Strumenti: `eix-update -q`.
- `/maintenance/eclean`: anteprima `eclean-dist|eclean-pkg -p [-d]`; «Cancella»
  solo per un'anteprima riuscita dell'ultima ora, con la casella spuntata,
  stessi argomenti senza `-p`.
- Pagina di un pacchetto: «Applica con euse», un job `-E` e uno `-D`.
  `-R` e `-P` non sono esposti.
- Non provato: agent vero. Su questo host `eclean-dist` si ferma finché
  `buildovl` non ha la cache md5 (portuale #1147).
