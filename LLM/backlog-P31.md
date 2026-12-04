# P31 — Badge «Aggiornabile»: residui di P28

Status: open

## Cosa manca

- `[use]` negli atomi di keyword/mask/unmask e' ignorato (riga scartata):
  eix non da' i flag USE per versione, servirebbero (equery/portageq per
  ogni versione) per valutarli.
- `package.env`: `ACCEPT_KEYWORDS` e' trattato come sostitutivo delle keyword
  globali dell'host per i pacchetti coperti (come richiesto). In Portage la
  variabile e' incrementale: da verificare se per il calcolo di visibilita'
  conti l'env per pacchetto e se l'impilamento con il valore globale vada
  reso fedele (oggi un valore senza `-*` non si somma al globale).
- `package.env` ignora le altre variabili (`USE`, `FEATURES`...) e le
  espansioni shell diverse da `$ACCEPT_KEYWORDS`.
- La scheda Configurazione (P10) legge ancora le directory `package.*` senza
  ricorsione e senza saltare nascosti/backup, diversa dal badge.
- Restano da P25: piano fresco solo con le opzioni di default,
  `package.unmask`/`package.mask` del profilo non letti, `-*`/`~arch` e
  `-arch` per atomo oltre il caso base.
