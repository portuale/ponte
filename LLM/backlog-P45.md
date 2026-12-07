# P45 — seconda scheda in sola lettura

Status: DONE 2026-12-07 (branch main; era: OPEN). Residuo: P46.

Fatto:
- `static/ponte.js`: `PonteTerm` riceve `{"error":"busy"}` da `/ws/terminal`,
  smonta xterm, disabilita Ctrl+C/Copia/Stacca, scrive «sola lettura» nella
  barra e mette al suo posto `<ponte-log job=…>` (il viewer di P43) più il
  pulsante «Prendi il controllo» (ricarica la pagina e riprova l'attach).
- Nessuna modifica al protocollo: il viewer usa `view`/`view_move` e non ha
  alcun canale verso l'input del job.
- `tests/terminal_ws.rs`: `busy_tab_can_still_watch_the_job_read_only`
  (scrittore attaccato, seconda scheda `busy`, viewer riceve frame, byte
  inviati al viewer non arrivano al job). Il test reale ignorato accetta anche
  la configurazione TLS (`PONTE_AGENT_*`).

Note:
- Il passaggio da xterm al viewer non è provato in un browser vero (solo
  logica e protocollo).
- Il viewer mostra il testo decodificato dall'agent, non lo schermo
  dell'applicazione a schermo intero (vim, ecc.): è la stessa vista di P43.
