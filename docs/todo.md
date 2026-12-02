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
