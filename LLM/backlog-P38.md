# P38 — job di scrittura via agent

Status: DONE 2026-12-07 (branch main; era: OPEN). Residui: P42 (fatto) e P43.

Fatto:
- `JobManager::set_agent(Arc<AgentLink>)` (chiamato da `AppState::new` e
  `with_agent`); in `run_job`, i job che non sono `tool` vanno a
  `run_job_on_agent` quando `AgentLink::route()` non è `Ok(None)`. Una
  configurazione sbagliata (socket e addr insieme) fa fallire il job invece
  di farlo girare in locale senza privilegi.
- `src/agent/job.rs`: `run` fa `run`, poi un giro ogni secondo (o appena
  arriva un evento): `get`, poi `log` finché non raggiunge la fine; a stato
  finale la copia del log è completa prima di chiudere il job. `cancel`
  arriva una volta sola come `^C` (nessun `kill`: decisione del proprietario).
  Su errore di trasporto riapre la connessione ogni 2 s; il job vive
  nell'agent, non nella connessione. `Invalid` da `get` = l'agent non
  conosce più il job: il job fallisce con quel motivo.
- `PtyCleaner`: toglie sequenze di escape (CSI, OSC, set di caratteri) e
  normalizza `\r\n`/`\r`; regge i tagli fra blocchi (provato con ogni
  dimensione di blocco). I byte originali restano nell'agent.
- I job `tool` (qcheck, revdep-rebuild -p...) restano locali: sola
  lettura, funzionano senza root; spostarli è una scelta a parte.
- L'esito `Failed` dell'agent con `cancel_requested` vale `Cancelled`, come
  per i job locali; `verdict_exit_is_ok` si applica anche qui.

Provato: agent finto (`tests/jobs_agent.rs`, 6 test) e agent vero con
`EPREFIX=/tmp/ponte-agent2/prefix` (l'agent ammette solo programmi in
`$EPREFIX/usr/bin`, quindi `PONTE_PORTUALE_BIN` deve essere lì): test
ignorato `real_agent_runs_a_job` con `PONTE_TEST_AGENT_SOCKET` e
`PONTE_TEST_PORTUALE`. Il cancel su un agent vero non è stato provato
(servirebbe un job lungo).

P42 — punti dove ponte costruisce un `--pretend` di un `emerge`:
`catalog.rs` (anteprima pacchetto), `api.rs` (piano `/updates`, depclean,
installazione), `pages_ops.rs`, `templates.rs`. Il flag va aggiunto solo
quando `AgentLink::route()` è `Ok(Some(_))`, e fa parte della chiave di cache.
