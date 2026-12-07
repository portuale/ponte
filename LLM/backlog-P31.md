# P31 — Badge «Aggiornabile»: residui di P28

Status: DONE 2026-12-04 (branch main). Residui in `LLM/backlog-P34.md`.

## Cosa manca

- `[use]` negli atomi di keyword/mask/unmask e' ignorato (riga scartata):
  eix non da' i flag USE per versione, servirebbero (equery/portageq per
  ogni versione) per valutarli.
- `package.env`: `ACCEPT_KEYWORDS` e' incrementale come in Portage (anche
  `CONFIG_PROTECT`, `FEATURES`, `USE`, `USE_EXPAND*`...): le parole si
  impilano sulle keyword globali, `-*` azzera, `~amd64` da solo implica
  `amd64`. Tutte le righe che coprono il pacchetto si impilano in ordine.
- `package.env` ignora le altre variabili (`USE`, `FEATURES`...) e le
  espansioni shell diverse da `$ACCEPT_KEYWORDS`.
- La scheda Configurazione (P10) legge ancora le directory `package.*` senza
  ricorsione e senza saltare nascosti/backup, diversa dal badge.
- Restano da P25: piano fresco solo con le opzioni di default,
  `package.unmask`/`package.mask` del profilo non letti, `-*`/`~arch` e
  `-arch` per atomo oltre il caso base.

## Fatto (2026-12-04)

- Scheda Configurazione (P10): `pages_ops::read_package_lines` usa
  `pkgrules::read_rule_lines_labeled` (ricorsione fino a 4 livelli, nascosti
  e `~`/`.bak` saltati, ordine alfabetico), lo stesso lettore del badge
  (`read_rule_lines` ne e' un wrapper). Tetto di 500 righe invariato; la
  colonna file mostra il percorso relativo (`package.use/sub/x`). Formato API
  invariato. Test: `labeled_reader_shares_rules_and_caps_lines`.
- Profilo `package.mask`/`package.unmask`: NON implementato, non necessario.
  Verifica su questo host (profilo `vivo/desktop` con `parent` su
  `gentoo:default/linux/amd64/23.0/desktop/plasma/systemd`): `sestante eix
  --json` da' `masked: true` per tutte le versioni di `sys-apps/musl-locales`,
  `sys-kernel/hurd` e `llvm-runtimes/libgcc`, mascherate solo da
  `profiles/base/package.mask`, e `masked: false` per `dev-libs/libaio` e
  `kde-plasma/drkonqi`, mascherati da `base` ma smascherati piu' a valle nella
  catena. Quindi eix applica gia' la catena, comprese le negazioni `-atomo`
  e gli unmask dei sotto-profili; rileggerla duplicherebbe la logica con
  il rischio di divergere. Costo evitato: nessuna lettura/parsing ulteriore.
- `-*`, `~arch`, `-arch`, `-~arch` per atomo: test
  `minus_star_and_arch_words_follow_portage_semantics` (stabili dell'host
  azzerate da `-*` solo per quel pacchetto, `-*` azzera anche `**`/`*`/`~*`
  precedenti, `~arch` implica `arch`, `-arch` toglie solo le stabili,
  `-~arch` solo i testing, ordine delle parole e delle righe). Nessun bug
  trovato: il comportamento esistente coincide con la semantica Portage.

## Residui

Passati a P34: `[use]`, variabili di `package.env` diverse da
`ACCEPT_KEYWORDS` (che e' incrementale), piano
fresco con opzioni non di default.
