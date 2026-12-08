# P54 — Installa su un client

Status: BLOCCATA (portuale #1022).

Dipende da portuale #1022.

- `Job` guadagna `target_host: Option<String>` (`serde(default)`, i job vecchi si caricano).
- L'argv si costruisce in un solo punto (`src/remote.rs`, nuovo) e lo usano API, pagine e lotti (P55).
- Errori `rc 255`, orologio, host-key: nel log finché non c'è #1027 (P58).
- Test con `--remote-transport=local` sull'agent vero.
- Costruttore dell'argv (`src/remote.rs`) e `Job.target_host` fatti con P55; resta l'interfaccia «Installa su…» e la prova con agent vero, bloccate da portuale #1022.
