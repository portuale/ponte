# P62 — Anteprima vera di un aggiornamento su un client

Status: DONE 2026-12-23.

Richiesta registrata in `portuale` come #1119 (2026-12-22, commit `0be3e1c4`, ramo `backlog/open-1222`); non implementata.

`MRG_OPTIONS` in `portuale-agent-proto/src/validate.rs` non contiene `--pretend` (né `-p`): serve quella riga nell'allowlist.

- Si cambia solo la fonte dei dati: `mrg --pretend --remote-hostname=…` con la stessa cache del piano locale, e si toglie il marcatore «finta» dal template e dai test.
- Il template della pagina finta (P56) è già quello che userà il piano vero.
- Opzioni, `--keep-going` e avviso «solo pacchetti binari» restano come in P56.


## Decisioni del 2026-12-22 (riferite dalla sessione portuale)

- #1119: l'anteprima non deve modificare nulla né sul server né sul client; l'anteprima remota va corretta prima di ammettere `--pretend`.
- Da verificare in portuale: l'anteprima sembra risolvere sui pacchetti installati del server, non del client. Finché è così, ponte non deve presentarla come piano del client.


## Avviso del 2026-12-22 (sessione portuale, #1129)

Un run remoto, anche reale, risolve sui pacchetti installati del **server**, non del client: finché #1129 non è chiusa il piano mostrato o eseguito non è affidabile.

2026-12-23: #1129 è in `main` e l'avviso qui sopra è superato; resta portuale #1131 (un client non riceve gli spostamenti di `profiles/updates`).

## Fatto (2026-12-23)

- `remote::preview_argv`: lo stesso argv di «Aggiorna client» più `--pretend`.
- Job `client-preview` sull'agent del client (come la verifica); la pagina è
  `/updates?dest=<client>&preview=<job>`, con `/fragments/client-preview` per
  l'attesa; il job di un altro client o di altro tipo non si mostra.
- `src/client_preview.rs` legge le righe `[binary …]` e `would ship N unit(s)`:
  `mrg` non ha `--json` nell'allowlist. Il log intero resta nella pagina.
- Solo i pacchetti indicati: l'allowlist `mrg` non ammette `-u -D -N`, quindi
  `@world` resta rifiutato (nota di P56); per aggiornare il world di un client
  va chiesto a portuale. Le altre opzioni della pagina sono disattivate.
- Non provato: un client vero con un agent vero; il formato delle righe è
  quello di `portuale emerge -p` di questa macchina.
