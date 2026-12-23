# P71 — `edb` dei client rifiutato dall'agent

Status: done.

- portuale #1132 (commit `362b4d71`) ha tolto `--remote-edb` dall'allowlist `mrg`;
  ponte aveva tolto il campo (`4b7b074`) e l'ha rimesso il 2026-12-23: la
  sessione portuale ripristina l'opzione (riferito dal proprietario), perché
  `--remote-ledger-dir` e `--remote-ssh-args` sono comunque ammessi.
- Al 2026-12-23 il ripristino non è in `main` (`981eeaebc`).
- Alla chiusura: togliere `c.edb = None` dal test in `src/remote.rs`, DONE.

- 2026-12-23: in `main` di portuale (`ca396b3b7`); tolta la riga dal test.
