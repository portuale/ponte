# P62 — Anteprima vera di un aggiornamento su un client

Status: bloccata (repo `portuale`: allowlist `mrg` senza `--pretend`; #1021 è chiusa dal 2026-12-13).

Richiesta registrata in `portuale` come #1119 (2026-12-22, commit `0be3e1c4`, ramo `backlog/open-1222`); non implementata.

`MRG_OPTIONS` in `portuale-agent-proto/src/validate.rs` non contiene `--pretend` (né `-p`): serve quella riga nell'allowlist.

- Si cambia solo la fonte dei dati: `mrg --pretend --remote-hostname=…` con la stessa cache del piano locale, e si toglie il marcatore «finta» dal template e dai test.
- Il template della pagina finta (P56) è già quello che userà il piano vero.
- Opzioni, `--keep-going` e avviso «solo pacchetti binari» restano come in P56.
