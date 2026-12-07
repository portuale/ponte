# P43 — viewer del log con colori e scroll dall'agent

Status: DONE 2026-12-07 (branch main; era: OPEN).

Fatto:
- `src/agent/viewer.rs`: `ViewSession` (come `AttachSession`: lettura in un
  task, scrittura sull'altra metà) con `move_to`, `rate`, `close`.
- `GET /ws/log/{id}` in `src/terminal.rs`: apre una `view` in coda
  (`rows` dalla query, 1..=200, 4 fps); inoltra `{"frame": ViewFrame}` così
  come arriva (testo e `styles` con colori `{indexed}`/`{rgb}`); accetta
  `{"move":{"anchor":"tail"|{"line":N},"rows":R}}` e `{"rate":F}` (limitato
  a 4); manda `{"status","exit"}` quando lo stato del job cambia;
  `{"error":"not_on_agent"}` per job locali, ignoti o già rimossi
  dall'agent.
- `static/ponte.js`: `<ponte-log>` prova il WebSocket e, su `not_on_agent` o
  errore prima del primo frame, usa il polling di prima. In modalità
  viewer: spaziatore alto `total_lines` righe e finestra posizionata a
  `first_line`, `move` quando scorri (60 ms di attesa, una volta per
  posizione), «coda» quando sei in fondo, `rate` 0 a scheda nascosta.
  `lineSegments`, `runLook`, `paletteColor` sono funzioni pure esportate.
- `tests/js/ponte_view.test.mjs` (`node --test tests/js`): segmenti per
  caratteri e non per unità UTF-16, palette 256, classi ANSI, `reverse`.
- Il log locale ripulito (P38) resta: download, ripiego e SSE ne hanno
  bisogno; non è più quello che la pagina mostra per un job sull'agent.

Non provato: il rendering in un browser vero (scroll, `ResizeObserver`,
cambio scheda): serve un giro a mano su `/queue?job=…`.
