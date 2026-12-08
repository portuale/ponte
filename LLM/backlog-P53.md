# P53 — Verifica di un client (preflight come job)

Status: BLOCCATA (portuale #1022).

Aspetta solo l'allowlist di `mrg` nell'agent (#1022). Il preflight da solo esiste già: `mrg --remote-hostname=H` senza atomi e senza `--remote-binpkg` chiama `run_remote` (`remote/plan.rs`), esegue i controlli e non scrive nulla sul client né nel ledger. Portuale #1024 (ridotta) aggiunge solo l'output: una riga per controllo, `--json`, codice 255 per «irraggiungibile».

- Il job di verifica è un job normale (`kind: client-check`) con `target_host`.
- Prima versione: esito dal testo di `print_preflight_report` (`>>> Remote preflight H: ok` o i fallimenti); il codice 1 vale per controllo fallito e per client irraggiungibile, quindi la causa si distingue dal testo.
- Con #1024 e poi #1027 (eventi `remote_preflight`) si passa all'output per controllo senza cambiare i messaggi.
- Soglia di «scaduto»: 24 ore, configurabile con `PONTE_CLIENT_CHECK_MAX_AGE`.
