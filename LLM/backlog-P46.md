# P46 — prove su TLS con un agent vero come root

Status: DONE 2026-12-07 (branch main; era: OPEN). Residui: P47, P48.

Setup (non permanente): agent come root con `systemd-socket-activate -E
EPREFIX=/Portuale -E "CONFIG_PROTECT=/etc /etc/portage"`, socket `unix` e
`tcp` (127.0.0.1:47631), certificati di prova in `/tmp/ponte-tls`
(`docs/agent-tls.md`), `--allow-root-shell`. Test ignorati con
`PONTE_AGENT_ADDR/CA/CERT/KEY/SERVER_NAME` (uno alla volta: l'agent ha un
solo job per volta).

Provato:
- `terminal_ws`: `real_agent_shell_echoes_a_command`, `real_agent_view_decodes_colours`.
- `jobs_agent`: `real_agent_runs_a_job` (piano di `emerge -p @world`),
  `real_agent_runs_sestante_tools` (`qcheck`, `revdep-rebuild -p`),
  `real_agent_cancels_a_running_job`, `real_agent_merges_a_package`
  (`app-portage/eix`; `dev-libs/elogmsgpkg-1.0` con
  `PONTE_TEST_EXPECT_ELOG=warn`), `real_agent_runs_dispatch_conf` e
  `real_agent_dispatch_conf_applies_a_pending_update`.

Corretto:
- exit 1 di `dispatch-conf`/`etc-update` («niente da fare») è un verdetto.
- messaggi elog senza a capo finali, margini ridotti (`.lg-msg p`).
- `docs/agent-tls.md`: `-E` per le variabili (l'agent non eredita la shell) e
  `CONFIG_PROTECT`.

Note:
- I merge di prova sono andati sul vero `/usr` (EPREFIX serve solo a trovare i
  binari); `elogmsgpkg` è stato rimosso con `emerge -C`, `eix` è una
  reinstallazione.
- Il tuo `package.mask` ha ricevuto una riga (`=dev-python/pathspec-0.0.1`)
  dal test di `dispatch-conf`, autorizzata dal proprietario.
