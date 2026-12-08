# P53 — Verifica di un client (preflight come job)

Status: BLOCCATA (portuale #1024).

Dipende da portuale #1024 (preflight senza piano) e #1022 (allowlist di `mrg` nell'agent).

- Il job di verifica è un job normale (`kind: client-check`) con `target_host`.
- L'esito si legge dagli eventi `remote_preflight` (#1027) quando ci sono, dal testo prima.
- Soglia di «scaduto»: 24 ore, configurabile con `PONTE_CLIENT_CHECK_MAX_AGE`.
