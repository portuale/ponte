# P40 — terminale interattivo

Status: DONE 2026-12-07 (branch main; era: OPEN). Residuo: P45.

Fatto:
- `src/agent/attach.rs`: `AttachSession` apre una connessione, fa `attach`,
  poi divide lo stream: un task legge i frame e li passa su un canale
  (`AttachEvent::{Data, End, Refused, Closed}`; gli ack di input/resize/detach
  sono scartati), la sessione scrive `AttachInput` (a pezzi da 4096 byte),
  `Resize`, `Detach`. Una lettura non viene mai interrotta a metà da un
  `select!`.
- `src/terminal.rs`: `/shell` (pagina), `POST /shell/run` (solo
  `dispatch-conf` e `etc-update`, via `sestante`), `POST /shell/root`,
  `GET /ws/terminal/{id}`. `Origin` deve coincidere con `Host` (WebSocket e
  moduli): senza controllo, una pagina qualsiasi aprirebbe un terminale root
  sul browser di chi ha ponte aperto.
- Protocollo del WebSocket: binario = tasti/output; testo JSON
  `{"resize":{"rows","cols"}}` dal browser, `{"start":{rows,cols,screen}}`,
  `{"end":"<stato>"}`, `{"error":"waiting|busy|finished|agent|not_found"}`,
  `{"warn":…}` dal server. `waiting` fa riprovare il browser ogni secondo
  (job in coda o in avvio).
- `<ponte-term job=…>` in `static/ponte.js`: xterm.js con fit e webgl,
  Ctrl+C, copia, stacca; ridimensiona con `ResizeObserver`.
- `Job.agent_job` (id del job sull'agent) esposto in JSON; `Apri come
  terminale` nella Coda; il job `shell` non si ripete con «Ripeti».
- `axum` con la feature `ws` e, solo per i test, `tokio-tungstenite` e
  `futures-util` (già nell'albero); `Cargo.lock` aggiornato.

Note:
- La shell root è il job `<PONTE_SHELL_BIN> -l`: l'agent ammette esattamente
  `<EPREFIX>/bin/bash -l`, quindi con `EPREFIX=/Portuale` serve
  `PONTE_SHELL_BIN=/Portuale/bin/bash` e quel file deve esistere.
- Il job occupa l'unica posizione della coda (un job alla volta, D7), sia in
  ponte sia nell'agent: finché la shell è aperta gli altri aspettano.
- Provato: agent finto (6 test, con `busy`, origine, moduli) e agent vero
  con `--allow-root-shell` (test ignorato `real_agent_shell_echoes_a_command`).
