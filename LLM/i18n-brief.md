# Come si traduce un file (P51)

Repo: /home/vivo/repo/PORTUALE/ponte. Il testo sorgente e' italiano e il testo
italiano stesso e' la chiave. L'italiano mostrato NON deve cambiare di un byte.

## Template askama (templates/*.html)
Ogni testo visibile in italiano diventa una chiamata:
  {{ crate::i18n::t("Testo italiano") }}
Vale per: testo tra i tag, `title=`, `aria-label=`, `placeholder=`, `alt=`,
`<option>`, `value=` dei pulsanti se visibili, testo dentro <script> inline.
- Con variabili: usa segnaposto {0}, {1}: {{ crate::i18n::tf("Job {0} fallito", [&id, &n]) }}
  (se askama non accetta l'array, spezza la frase in frammenti attorno alla
  variabile, ognuno con il proprio t(...)). Per i valori usa riferimenti
  (`&x`); se l'espressione e' complessa, spezza la frase.
- Dentro `{% if %}`/`{% match %}` traduci ogni ramo.
- Non toccare: classi CSS, id, URL, nomi di comandi/pacchetti/opzioni, output di
  portage, valori `name=`/`value=` inviati al server, commenti HTML.
- Il testo tradotto e' escapato da askama come prima: non usare `|safe`.
- Se un testo e' gia' dentro una stringa Rust (variabile del template, es.
  `{{ agent_text }}`) NON lo tradurre qui: e' lavoro dei file .rs; segnalalo
  nel rapporto finale (nome della variabile e file Rust che la produce).

## File Rust (src/*.rs)
Stringhe italiane destinate all'utente (errori mostrati nella pagina, etichette,
stati, messaggi di job): `crate::i18n::t("...")` restituisce String;
con argomenti `crate::i18n::tf("... {0} ...", &[&a, &b])`.
- Sostituisci `format!("... {} ...", x)` con tf("... {0} ...", &[&x]).
- NON tradurre: log/tracing, messaggi per sviluppatori, panic/expect, campi e
  messaggi dell'API JSON (`/api/v1`), argv, output di programmi esterni, test.
  In dubbio: se l'API JSON la espone come dato, non tradurre.
- I test esistenti confrontano l'italiano e devono restare verdi (la lingua di
  default e' l'italiano).
- Le costanti `const X: &str = "..."` italiane non possono chiamare t(): trasforma
  in una funzione, o traduci nel punto d'uso.

## JavaScript (static/*.js)
Una funzione `t("testo italiano")` (importata da ./i18n.js) per le stringhe visibili.

## Plurali
Dove il testo cambia con un numero: `crate::i18n::tn("{0} pacchetto", "{0} pacchetti", n)`
(Rust) o `{{ crate::i18n::tn("{0} pacchetto", "{0} pacchetti", n) }}` (template; n i64).
La chiave e' la forma singolare. Se un template ha gia' due rami if/else per
singolare e plurale, lasciali.

## Catalogo
Per ogni chiave scrivi la traduzione inglese (naturale, concisa, stessa
punteggiatura, stessi segnaposto {0}, {1}) in `i18n/parts/<tuo-nome>.json`,
un oggetto JSON piatto {"testo italiano": "English text"}. Non toccare
i18n/parts/<nome>.json (lo unisce il coordinatore). Le chiavi nel JSON sono la stringa
italiana dopo l'unescape (`\"` diventa `"`).
Termini: coda=queue, Scopri=Discover, Installati=Installed, Aggiornamenti=Updates,
Configurazione=Configuration, Strumenti=Tools, pacchetto=package, job=job,
agent=agent, grafo=graph, messaggi elog=elog messages.

## Verifica
- `python3 LLM/tools/i18n_keys.py <i tuoi file>` deve dire 0 mancanti
  (le chiavi sono cercate in i18n/en.ftl e in i18n/parts/*.json).
- `cargo build` deve compilare (se un altro agent sta compilando, aspetta il lock).
- Non committare, non toccare file fuori dalla tua lista.
