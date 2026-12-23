# P72 — Pulizia delle directory temporanee dei test

Status: open.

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

## Da fare

- Un solo aiuto condiviso che crea la directory e la toglie in `Drop`, così la
  pulizia avviene anche quando il test fallisce (panico); i job ancora in corso
  nel test vanno fermati prima.
- Un controllo ripetibile: contare le voci `ponte-*` in `TMPDIR` prima e dopo
  `cargo test` e `node --test tests/js`.
- Se arriveranno test con `sudo`: i file di `root` vanno tolti dal test stesso,
  non lasciati a una pulizia manuale.
- La parte per `portuale` è già stata chiesta dal proprietario alla sua sessione.
