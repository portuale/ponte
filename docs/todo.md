# Ponte — modifiche pianificate

Elenco delle modifiche concordate e non ancora fatte. Quando una voce è chiusa si sposta nel commit che la chiude e si toglie da qui.

## Strumenti: opzioni in formato lungo, con descrizione

- Data: 2026-12-02.
- Le opzioni degli applet nella pagina Strumenti (`src/tools.rs`, `templates/tool.html`) devono usare il **formato lungo** quando l'applet lo offre: `-l` → `--lastmerge`, e così via per ogni flag dell'allowlist.
- Meglio ancora se accanto a ogni opzione è **visibile una descrizione** (una riga in italiano, ad esempio nel menu a tendina o come testo sotto il campo), non solo il nome.
- Da verificare per applet con `sestante <applet> --help` quale forma lunga esiste davvero: dove manca, si tiene la forma corta ma con la descrizione.
- L'allowlist deve accettare lo stesso flag in entrambe le forme (corta e lunga), mostrando e passando all'applet la lunga; i test di rifiuto restano (per esempio `qlop -n` non valido).

## Altre voci aperte

- **Avanzamento del piano** (`architecture.md` §5.1): evento `progress` lato portuale e frammento `plan-progress` lato ponte; D9 in attesa di misura.
- **Cache delle letture** (roadmap 5): `/updates` impiega circa 17 s a ogni apertura; cache con invalidazione inotify e `stale-while-revalidate`.

## Meccanismo a backlog (idea, 2026-12-02)

In seguito si potrebbe passare da questo elenco a un backlog con le stesse regole di portuale (vedi `portuale/LLM/backlog-tasks.md` e la skill `portuale-slice-delivery`):

- numeri **sequenziali e mai riutilizzati**; prima di aprirne uno si cerca il successivo libero;
- ogni residuo di un lavoro ha un **proprio numero**: nulla resta solo in un messaggio di commit;
- stati di chiusura con significato fisso: **DONE**, **WITHDRAWN** (premessa sbagliata o lavoro rimosso), **WONTFIX** (decisione del proprietario), **CANTFIX**, *non riproducibile*, con la data e la motivazione in una riga;
- la voce e l'intestazione `Status:` del piano si chiudono **nello stesso commit** che chiude l'ultima fetta;
- un controllo automatico dei documenti (come `doc_status_check.py`) per numeri duplicati, intestazioni dei piani e stati.

Da decidere quando si parte: dove sta il file (`LLM/` o `docs/`, vedi la regola di divisione), il prefisso dei numeri (per non confonderli con quelli di portuale) e se riportare qui le voci già annotate in questo file.
