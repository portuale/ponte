# P52 — Client remoti: registro e pagine `/clients`

Status: DONE.

Registro e pagine, nessun comando lanciato.

- Registro in `PONTE_CLIENTS_FILE` (default `/var/lib/ponte/clients.json`, `StateDirectory=ponte` nell'unità systemd).
- Da P52 i comandi non partono: nessuna azione del registro lancia qualcosa.

- File `clients.json` nella directory di stato (`PONTE_CLIENTS_FILE`), scrittura atomica, versione dello schema.
- Campi: nome (unico), agent (nome dell'agent, default `default`: P60), host, user, port, key_file, strict_host_key (`accept-new|yes|no`), root, etc_portage, vdb, edb, portuale_dir, ssh_args, portuale_binary, timeout, max_clock_skew, require_ledger_match, nota, ultimo_preflight.
- Il percorso della chiave non si legge né si copia: ponte non gestisce chiavi (una pagina per crearle è P61).
- Validazione condivisa tra API e modulo, errore leggibile sotto il campo come per «Argomenti extra».
- Wireframe nuovi in `docs/wireframe/` prima dei template.
