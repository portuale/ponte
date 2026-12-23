# P21 — Allowlist più larga

Status: DONE 2026-12-23.

Richiesta registrata in `portuale` come #1123 (2026-12-22, commit `55029f32`, ramo `backlog/open-1222`); non implementata.

`--getbinpkg`/`-g`/`-G` sono già nella classe `Update` dell'allowlist (portuale `validate.rs`, 2026-12-09); ponte li accetta da `UPDATE_OPTS` (2026-12-04).

- Resta `revdep-rebuild` ammesso solo con `-p`: il proprietario lo vuole abilitabile anche senza, da chiedere a portuale.
- Da verificare se è sicuro come job root: binhost solo da `make.conf`, firme GPG.


## Decisioni del 2026-12-22 (riferite dalla sessione portuale)

- #1123: `revdep-rebuild` senza `-p` non si ammette: `sestante` non lancia mai `emerge`, quindi non farebbe nulla. Questo supera la richiesta qui sopra.
- Flusso in ponte, in due job: `sestante revdep-rebuild -p --json`, poi un normale `emerge --oneshot cat/pn:slot …` con i pacchetti letti dal primo.
- Portuale aggiungerà solo la riga `--json` nell'allowlist (non ancora fatta).

## Fatto (2026-12-23)

- `/maintenance/revdep` (da Strumenti): «Analizza» accoda sull'agent
  `sestante revdep-rebuild -p --json`; la pagina elenca file e librerie mancanti.
- «Ricompila»: `portuale emerge --oneshot cat/pn:slot …` con l'elenco letto dal
  log dell'ultima analisi, mai dal browser.
- L'uscita vera su questa macchina è senza librerie rotte; le righe con file
  rotti sono provate solo su un esempio costruito dal sorgente dell'applet.
