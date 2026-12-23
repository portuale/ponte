# P54 — Installa su un client

Status: DONE.

Dipende da portuale #1022.

- `Job` guadagna `target_host: Option<String>` (`serde(default)`, i job vecchi si caricano).
- L'argv si costruisce in un solo punto (`src/remote.rs`, nuovo) e lo usano API, pagine e lotti (P55).
- Errori `rc 255`, orologio, host-key: nel log finché non c'è #1027 (P58).
- Test con `--remote-transport=local` sull'agent vero.
- Costruttore dell'argv (`src/remote.rs`) e `Job.target_host` fatti con P55; resta l'interfaccia «Installa su…» e la prova con agent vero, bloccate da portuale #1022.

## S21 (2026-12-09)
- fatto (commit 0c41570c7fd7c016c1e147fd94b9b90729b7320e9441e95365de9d0dd4f2dcd2, T20–T21): «Installa su…» nelle pagine Pacchetto (Scopri porta a quelle), con il `POST /batches` di P55, avviso «solo pacchetti binari» e nota che `--pretend` resta locale; badge del client e filtro `?dest=` in coda e nel dock.
- la prova con un agent vero e un client vero resta in P48.


## Avviso del 2026-12-22 (sessione portuale, #1129)

Un run remoto, anche reale, risolve sui pacchetti installati del **server**, non del client: finché #1129 non è chiusa il piano mostrato o eseguito non è affidabile.

2026-12-23: #1129 è in `main` e l'avviso qui sopra è superato; resta portuale #1131 (un client non riceve gli spostamenti di `profiles/updates`).
