# P21 — Allowlist più larga

Status: bloccata (repo `portuale`, richiesta registrata; #981 è chiusa).

Richiesta registrata in `portuale` come #1123 (2026-12-22, commit `55029f32`, ramo `backlog/open-1222`); non implementata.

`--getbinpkg`/`-g`/`-G` sono già nella classe `Update` dell'allowlist (portuale `validate.rs`, 2026-12-09); ponte li accetta da `UPDATE_OPTS` (2026-12-04).

- Resta `revdep-rebuild` ammesso solo con `-p`: il proprietario lo vuole abilitabile anche senza, da chiedere a portuale.
- Da verificare se è sicuro come job root: binhost solo da `make.conf`, firme GPG.
