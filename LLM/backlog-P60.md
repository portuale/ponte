# P60 — Più agent: job in parallelo su gruppi di client

Status: DONE.

Portuale #1026 è chiusa senza codice (decisione del proprietario 2026-12-08): l'agent resta a un job alla volta (`running: Option<JobId>` e circa 15 punti di `runner.rs` lo assumono) e per più host insieme si usano più agent, uno per gruppo di host, ciascuno con socket e certificato propri. L'obiettivo è qualche decina di host; con centinaia si riapre #1026 e si rivede anche l'interfaccia.

Lavoro in ponte:
- configurazione con più agent (nome, socket o `host:porta` TLS, CA, certificato, chiave) al posto della sola serie `PONTE_AGENT_*`; la serie attuale resta come agent unico di nome `default`;
- `AgentClient` e `jobs.rs` oggi assumono un agent: un client per agent e il `Job` registra su quale agent gira;
- campo `agent` nel registro dei client (P52), con un valore di default;
- lotti (P55): job di agent diversi in parallelo, job dello stesso agent in sequenza; pagina del lotto con gli avanzamenti contemporanei;
- elenco dei job, coda e dock unificati su tutti gli agent, con il nome dell'agent;
- stato di agent nella sidebar per ciascuno.

Da tenere d'occhio portuale #1028: due `mrg` sullo stesso server condividono il `.partial` di un binario, la cache dell'indice binhost e la directory del socket di controllo ssh; non è ancora osservato sotto concorrenza.

Nota (2026-12-09): portuale #1028 non osservato sotto concorrenza; non provato con `mrg` vero.
