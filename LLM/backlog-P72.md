# P72 — Pulizia delle directory temporanee dei test

Status: DONE 2026-12-23.

## Richiesta (proprietario, 2026-12-23)

I test non devono lasciare file dopo che hanno finito, compresi quelli che usano
`sudo`.

## Stato al 2026-12-23

- In `/tmp` c'erano 5231 directory `ponte-*` (79 MB), tutte dell'utente; il
  proprietario le ha cancellate lo stesso giorno.
- Molti test creano `temp_dir().join("ponte-<nome>-<pid>-<ns>")` e non la
  rimuovono; il codice con `temp_dir` è in `tests/*.rs` e nei moduli di test di
  `src/`.
- In ponte non risultano test che usano `sudo` (ricerca in `src`, `tests`,
  `LLM/tools`).

## Fatto

- `.cargo/config.toml` imposta un `runner` e `.cargo/test-tmp.sh` esegue ogni
  binario di `target/*/deps/` con una `TMPDIR` nuova, tolta all'uscita (test
  falliti, `TERM`, `INT`, `HUP`; directory senza permessi comprese). Se non
  riesce a toglierla (file di `root`) il test risulta fallito.
- Il codice dei test non cambia: i nuovi test sono coperti da soli, purché usino
  `std::env::temp_dir()`.
- Verificato: nessuna voce nuova in `/tmp` e `/var/tmp` dopo `cargo test` e
  `node --test tests/js`.
- Non coperti: un binario di test lanciato a mano fuori da cargo, `kill -9`.
