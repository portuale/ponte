# P28 — Badge «Aggiornabile»: residui di P25

Status: open

## Cosa manca

- Atomi non supportati e ignorati in silenzio: glob parziali nel nome
  (`dev-python/foo-*`), `::repo` e `[use]` sono scartati (la riga vale per
  qualunque repo/USE), `=cat/pkg-1.2*` usa il prefisso di stringa (come PMS).
- Non letti: `package.env`/`env/` che cambiano `ACCEPT_KEYWORDS` per pacchetto,
  `package.unmask`/`package.mask` del profilo (eix riporta solo il risultato in
  `masked`), `package.accept_keywords` dentro sottodirectory annidate.
- `-*` azzera anche le keyword stabili dell'host per quel pacchetto (come
  Portage); `~arch` implica anche `arch`. Non c'e' `ACCEPT_KEYWORDS` per
  atomo con `-arch` oltre al caso base.
- Il piano fresco e' solo quello di default (`emerge -puDN @world`, nessuna
  opzione o esclusione): con opzioni diverse in `/updates` il badge non lo
  usa. L'indice del piano (`pretend::PlanIndex`) viene ricostruito a ogni
  richiesta di ricerca/dettaglio parsando l'output in cache: un piccolo
  indice memorizzato accanto al valore della cache lo renderebbe gratis.
- I file delle regole sono riletti a ogni richiesta (~0,3 ms con 99+15
  righe); una cache per mtime serve solo se diventano molto grandi.

## Costo misurato (P25)

Su 2136 pacchetti installati (19510 in eix), release, dati reali:
`annotate` ~3,0 ms senza regole, ~4,6 ms con le 99 righe di
`package.accept_keywords` e 15 di `package.mask` di questo host; lettura e
parsing dei tre file ~0,3 ms.
