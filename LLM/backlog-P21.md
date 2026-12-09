# P21 — Allowlist più larga

Status: bloccata (portuale #981).

`--getbinpkg`/`-g`/`-G` sono già nella classe `Update` dell'allowlist (portuale `validate.rs`, 2026-12-09); ponte li accetta da `UPDATE_OPTS` (2026-12-04).

- Resta `revdep-rebuild` ammesso solo con `-p`: il proprietario lo vuole abilitabile anche senza, da chiedere a portuale #981 con un numero libero.
- Da verificare se è sicuro come job root: binhost solo da `make.conf`, firme GPG.
