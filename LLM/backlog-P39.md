# P39 — progresso e prompt dall'agent

Status: DONE 2026-12-07 (branch main; era: OPEN). Residuo: P44.

Fatto:
- `jobs::JobProgress` (`apply` su una riga di evento) con `plan`,
  `pkg_start`, `phase`, `fetch`, `pkg_done`, `prompt`; righe non JSON e tipi
  non seguiti (`progress` del resolver, `elog`, `news`) non cambiano nulla.
  `pkg_start`, `phase` e `pkg_done` tolgono la domanda e il download.
- `agent::job::Hooks`: `started` (id del job sull'agent, serve a `answer`) ed
  `event` (ogni riga `raw` della sottoscrizione). Gli eventi arrivano dalla
  connessione con `subscribe_events`; quelli emessi prima della
  sottoscrizione (di solito `plan`) si possono perdere: `pkg_start` porta
  comunque `n` e `of`.
- `JobManager::answer`: solo se il job è `running`, ha una domanda e il
  testo è una delle scelte offerte; apre una connessione, `answer`, toglie la
  domanda.
- Pagina Coda e dock: barra con `aria-valuenow`, testo di avanzamento,
  bottoni della domanda; senza eventi (job locale) resta la barra
  indeterminata.

Note:
- L'agent rifiuta `--ask` («set by agent»), quindi un prompt compare solo se
  portuale ne emette uno senza `--ask`: il percorso è provato con l'agent
  finto, non con uno vero.
- `fetch` ha il totale `null` quando la dimensione non è nota; il testo mostra
  solo i byte scaricati.
- Provato su un agent vero: `emerge -p @world` arriva come `plan` (1478
  pacchetti). I merge veri richiedono root e non sono stati provati.
