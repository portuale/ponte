# P51 — internazionalizzazione (it → it + en)

Status: DONE (it + en su Fluent; docs/i18n.md). Richiesta del proprietario (2026-12-07): oggi il sito è in
italiano, deve essere tradotto almeno in inglese.

## Stato attuale (da misurare all'inizio)
- 31 template askama in `templates/` con testo italiano nel HTML
  (`shell.html` ha `<html lang="it">` fisso).
- Stringhe italiane nel Rust: `pretend`, `logs`, `catalog`, `terminal`,
  `validate`, `progress`, `sidebar`, `eix`, `tools`, `profile`, `pages_ops`,
  `templates`, `api`, `agent/client`, `agent/job` (errori, etichette, stati).
- Stringhe nel JS: `static/ponte.js`, `static/depgraph.js` (poche).
- Test che confrontano testo italiano: vanno rivisti.

## Decisioni da prendere (proposta in corsivo)
- Selezione lingua: *`?lang=` → cookie `lang` → `Accept-Language` → `it`*.
- Meccanismo: *catalogo di chiavi `it.toml`/`en.toml` (o `.ftl`) caricato a
  compile time con `include_str!`, funzione `t("chiave")` esposta ai template
  askama tramite un campo `lang`/`tr` nella struct della pagina*; valutare le
  crate `rust-i18n` o `fluent` contro il costo di un modulo proprio (~100 righe).
- JS: *le stringhe arrivano da un oggetto JSON incorporato nella pagina
  (`<script type="application/json" id="i18n">`)*, nessuna libreria.
- Selettore lingua nella barra laterale.
- Non si traducono: API JSON e nomi dei campi, output di portage/emerge,
  messaggi elog, log dei job.

## Tappe
1. Modulo `i18n` + catalogo + selettore + `<html lang>`; una pagina di prova.
2. Template, pagina per pagina (sostituire il testo con chiavi, `it` identico a oggi).
3. Stringhe Rust (errori, stati, etichette) e JS.
4. Catalogo `en`; test: stesse chiavi in entrambe, nessuna chiave mancante,
   le pagine principali rispondono 200 in entrambe le lingue.
5. Rivedere i test con testo italiano; documentare in `docs/` come aggiungere una lingua.

## Rischio
Cambio ampio e meccanico: farlo a tappe con `it` invariato, così ogni commit
resta verificabile con i test esistenti.
