# P62 — Anteprima vera di un aggiornamento su un client

Status: bloccata (portuale #1021).

`--pretend` non è ammesso oggi dall'agent per la classe `mrg`: oltre a #1021 serve anche quella riga nell'allowlist.

- Si cambia solo la fonte dei dati: `mrg --pretend --remote-hostname=…` con la stessa cache del piano locale, e si toglie il marcatore «finta» dal template e dai test.
- Il template della pagina finta (P56) è già quello che userà il piano vero.
- Opzioni, `--keep-going` e avviso «solo pacchetti binari» restano come in P56.
