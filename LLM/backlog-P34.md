# P34 — Badge «Aggiornabile»: residui di P31

Status: open

## Cosa manca

- `[use]` negli atomi di keyword/mask/unmask e' ignorato (riga scartata):
  eix non da' i flag USE per versione, servirebbero (equery/portageq per
  ogni versione) per valutarli.
- `package.env` ignora le altre variabili (`USE`, `FEATURES`...) e le
  espansioni shell diverse da `$ACCEPT_KEYWORDS`. `ACCEPT_KEYWORDS` resta
  sostitutivo (non incrementale) per decisione dell'utente.
- Il piano fresco (`in_plan`) vale solo per le opzioni di default di
  `/updates`; con opzioni diverse il badge non lo usa.
