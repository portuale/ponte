<p align="center"><img src="docs/logo/ponte-logo.svg" alt="Logo ponte" width="120"></p>

# ponte-daemon

Web UI (HTMX server-rendered + JSON API) for Gentoo package management.
`ponte-daemon` (axum) runs as an unprivileged user: it reads through the
`portuale`/`sestante` CLIs as subprocesses (never linked as libraries) and
hands every write job to `portuale-agent`, the only root component
(`docs/architecture.md`). Without an agent the write jobs run as ponte's own
user and fail for lack of privileges.

## Run

```bash
cargo build --release
# as an unprivileged user in the `ponte` group, with portuale-agent.socket active
PONTE_PORTUALE_BIN=/usr/bin/portuale \
PONTE_AGENT_SOCKET=/run/portuale/agent.sock \
PONTE_JOB_DIR=/tmp/ponte-jobs PONTE_STATE_DIR=/tmp/ponte-state \
     ./target/release/ponte-daemon
# open http://127.0.0.1:8080/
```

Env (`src/config.rs`, all `PONTE_*`):

| var | default | meaning |
|---|---|---|
| `PONTE_LISTEN` | `127.0.0.1:8080` | TCP address to bind |
| `PONTE_PORTUALE_BIN` | dev: `target/release/portuale`; prod: `/usr/bin/portuale` (set by the systemd unit) | portuale CLI, used directly for reads and named in the agent jobs (must be in `$EPREFIX/usr/bin`) |
| `PONTE_SHELL_BIN` | `/bin/bash` | shell della «Nuova shell root» (`<shell> -l`, solo con l'agent): con l'agent sotto un `EPREFIX` deve essere `<EPREFIX>/bin/bash`, l'unico percorso che l'agent ammette; l'agent deve avere `--allow-root-shell` |
| `PONTE_SESTANTE_BIN` | sibling `sestante` next to the portuale bin | eix backend |
| `PONTE_MAX_JOBS` | `1` | max concurrently running write jobs |
| `PONTE_JOB_DIR` | `/run/ponte/jobs` | per-job log files |
| `PONTE_EIX_CACHE` | `/var/cache/eix/portage.eix` | eix cache (409 + `run eix-update` hint when absent) |
| `PONTE_TIMESTAMP_CHK` | `/var/db/repos/gentoo/metadata/timestamp.chk` | last sync date in the sidebar (also invalidates the plan cache) |
| `PONTE_WORLD_FILE` | `/var/lib/portage/world` | world file |
| `PONTE_USE_FILE` | `/etc/portage/package.use` | package.use file |
| `PONTE_KEYWORDS_FILE` | `/etc/portage/package.accept_keywords` | package.accept_keywords file or directory |
| `PONTE_MASK_FILE` | `/etc/portage/package.mask` | package.mask file or directory (directories are read recursively, hidden files and backups skipped, same reader for the badge and the Configurazione tab) |
| `PONTE_UNMASK_FILE` | `/etc/portage/package.unmask` | package.unmask file or directory |
| `PONTE_PACKAGE_ENV_FILE` | `/etc/portage/package.env` | package.env file or directory: only `ACCEPT_KEYWORDS` assignments are used, to decide the «Aggiornabile» badge per package (incremental, like in Portage: the words stack on the host's global keywords for the covered packages, `-*` resets; nothing is executed) |
| `PONTE_ENV_DIR` | `/etc/portage/env` | directory of the env files named by package.env |
| `PONTE_MAKE_CONF` | `/etc/portage/make.conf` | make.conf file or `make.conf/` directory; `source`/`.` lines are followed (5 levels, read with ponte's own permissions, watched for changes). Only `$VAR`/`${VAR}` already assigned in make.conf (plus `PORTAGE_CONFIGROOT`, default `/`, and `EPREFIX`, default empty, from ponte's environment) are expanded in the path; backticks and any other expansion make the line ignored, with a note in the page and in `notes` of `GET /api/v1/config/make-conf`. Nothing is ever executed |
| `PONTE_MAKE_PROFILE` | `/etc/portage/make.profile` | symlink to the active Portage profile (read, never followed by a process); the watcher also follows its `parent` chain (profile files edited => effective values recomputed) |
| `PONTE_REPOS_CONF` | `/etc/portage/repos.conf` | `repos.conf` file or directory: the `location` of each `[section]` resolves `repo:path` lines in the profile `parent` files (path relative to the repo's `profiles/`; fallback `PONTE_PROFILE_REPOS` entries named like the repo, then `/var/db/repos/<repo>`). Plain read, nothing is executed. Its repositories' `metadata/news` (depth 1, at most 32 repositories, plus `PONTE_PROFILE_REPOS`) are watched too, so news of overlays invalidate the cached unread-news list within a poll. Watched, like the whole profile chain (24 directories, 256 paths) and the user profile `/etc/portage/profile` next to `make.profile`; the same chain's `make.defaults` (plus `use.mask`/`use.force` for `USE`) are stacked to rebuild the profile's own value of `USE`, `ACCEPT_KEYWORDS`, `FEATURES`... and tell, for a `-flag` of make.conf, whether the profile enabled, masked, had removed or never had it (tooltip, `note` in the API). The rebuilt value is used only if it agrees with `portageq envvar`; cycles, unreadable files, `source` or unsupported expansions fall back to the plain behaviour |
| `PONTE_PROFILE_REPOS` | `/var/db/repos/gentoo` | colon-separated repository roots whose `profiles/profiles.desc` feeds the read-only list of available profiles in `/config?s=make-conf` (the active profile's own repository is always read; the `metadata/news` of each is watched, see `PONTE_REPOS_CONF`); the list shows the host arch only, `?all=1` shows all |
| `PONTE_NEWS_DIR` | `/var/lib/gentoo/news` | state files of `eselect news` (read/unread/skip per repo): watched, so the cached unread-news list follows an external `eselect news read` within a poll (2 s) |
| `PONTE_VDB_DIR`, `PONTE_PORTAGE_DIR` | `/var/db/pkg`, `/etc/portage` | installed-packages database and Portage config directory, also watched by the read cache (changes drop `eix`, plan, `equery uses`, `portageq` and news reads) |
| `PONTE_LOG_DIR` | `/var/log/portage` | Portage log dir: build logs `*.log` and `elog/<cat>/` (page `/logs`). Not watched and never part of the global cache: the elog listing (`sestante elogv`) is recomputed at every request; the Emerge tab (`sestante qlop`, except `--running`) has its own 16-slot LRU cache validated at every request by one `stat` (device, inode, size, mtime) of `$ROOT/var/log/emerge.log` (`ROOT` from the environment, as sestante reads it), so it never serves data older than the file |
| `PONTE_EAGER_REFRESH` | `1` | `0` turns off the eager recompute of the hot cache entries after a change (2 s quiet period, never while a write job is queued or running); reads are then recomputed on the next visit; the `PONTE_EAGER_*` below tune it (a non-numeric or zero value keeps the default) |
| `PONTE_EAGER_QUIET_MS` | `2000` | quiet time after the last change before the eager recompute starts |
| `PONTE_EAGER_POLL_MS` | `5000` | how often to look again while a write job is queued or running |
| `PONTE_EAGER_WINDOW_SECS` | `600` | a cache entry counts as hot (recomputed eagerly) when it was asked for within this many seconds |
| `PONTE_EAGER_MAX_SLOTS` | `6` | hot entries recomputed per round (the default update plan always comes first) |
| `PONTE_EAGER_CHEAP_SLOTS` | `2` | of the `PONTE_EAGER_MAX_SLOTS` places, at most this many go to the per-input namespaces (`eix --exact` detail, one-package `emerge -p` preview, `equery uses`, free-text `eix` search), so the package pages visited lately do not crowd out the plan, Installati or the search |
| `PONTE_EAGER_PARALLEL` | `2` | recomputations running at once |
| `PONTE_AGENT_SOCKET` | non impostato | socket Unix del `portuale-agent`: con questa o con `PONTE_AGENT_ADDR` impostata i job di scrittura (install, remove, update, depclean, sync) girano sull'agent come root, con output PTY ripulito nel log locale e stato seguito dall'agent; i job `tool` (sola lettura) e le modifiche dei file restano locali; l'agent ammette solo programmi in `$EPREFIX/usr/bin` (i percorsi di `PONTE_PORTUALE_BIN` e `PONTE_SESTANTE_BIN` devono essere lì) |
| `PONTE_AGENT_ADDR` | non impostato | `host:port` TCP dell'agent con mTLS (TLS 1.3, ALPN `portuale-agent/0`); richiede CA, certificato e chiave; alternativa a `PONTE_AGENT_SOCKET` |
| `PONTE_AGENT_CA` | non impostato | CA (PEM) che firma il certificato del server agent |
| `PONTE_AGENT_CERT` | non impostato | certificato client (PEM), obbligatorio per l'agent |
| `PONTE_AGENT_KEY` | non impostato | chiave privata del client (PEM) |
| `PONTE_AGENT_SERVER_NAME` | host di `PONTE_AGENT_ADDR` | nome da verificare nel certificato del server; come generare i certificati: `docs/agent-tls.md` |

## systemd

Needs `portuale` and `portuale-agent` installed, with the agent's units from
`portuale/packaging/systemd/`. The agent admits only root and the `ponte` group
on its socket, so create the user first.

```bash
sudo install -m 755 target/release/ponte-daemon /usr/sbin/
sudo install -m 644 systemd/ponte.sysusers /usr/lib/sysusers.d/ponte.conf
sudo systemd-sysusers
sudo cp systemd/ponte.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now portuale-agent.socket ponte.service
systemctl status ponte.service
```

The unit runs `/usr/sbin/ponte-daemon` as `ponte:ponte` (plus the `portage`
group, to read `emerge.log` and the Portage logs) on `127.0.0.1:8080`, with
`PONTE_AGENT_SOCKET=/run/portuale/agent.sock` and
`PONTE_PORTUALE_BIN=/usr/bin/portuale`. It can write only its own
`/run/ponte/jobs` and `/var/lib/ponte`. There is **no authentication**: keep it
on the loopback address.

- With an `EPREFIX`, override `PONTE_PORTUALE_BIN` with
  `<EPREFIX>/usr/bin/portuale` and set `PONTE_SHELL_BIN=<EPREFIX>/bin/bash`; the
  agent's unit needs `Environment=EPREFIX=<EPREFIX>`.
- The root shell, `dispatch-conf` and `etc-update` need the agent started with
  `--allow-root-shell` (a drop-in, see the comments in the agent's unit).
- Read-only tools (`qcheck`, `revdep-rebuild -p`) and the pending-config diffs
  run as `ponte`, so they do not see files only root can read.
- `eix-update` stays on its external timer; the UI shows `eix_cache_mtime`
  and answers 409 `eix_cache_missing` when the cache is absent.

Frontend assets (`static/` JS/CSS) and askama `templates/` are embedded in
the binary via `include_str!` — no files to install, no CDN.

## 5 live probes (manual, needs root + real Portage)

Run in order; each is one checkable command + expected output.

```bash
B=http://127.0.0.1:8080
```

1. search — eix-backed search returns the `{ items, count }` envelope:

```bash
curl -s "$B/api/v1/packages/search?q=bash&limit=5" | head -c 400; echo
# {"items":[{"category":"app-shells","package":"bash",...}],"count":1}
```

2. detail — exact package detail:

```bash
curl -s "$B/api/v1/packages/app-shells/bash" | head -c 400; echo
# {"cp":"app-shells/bash","available_versions":[...],"installed_version":"..."}
```

3. updates pretend — inline pretend over `@world` (no job):

```bash
curl -s "$B/api/v1/updates?deep=true" | head -c 400; echo
# {"entries":[{"category":"...","outcome":"upgrade",...}],"count":N}
```

4. install job — enqueue a REAL `portuale emerge <atom>` (system-changing),
   then read the job and its log:

   > **WARNING:** this enqueues a real emerge that modifies the system.
   > Run it on a test host, or enqueue then immediately cancel (probe 5),
   > or pick a tiny already-installed atom. `POST /api/v1/operations/install`
   > has no pretend flag — the only pretend paths are the `GET /api/v1/updates`
   > above and `POST /api/v1/operations/depclean` with `{"apply":false}`.

```bash
JOB=$(curl -s -X POST "$B/api/v1/operations/install" \
  -H 'Content-Type: application/json' \
  -d '{"atom":"app-shells/bash"}' | python3 -c 'import sys,json; print(json.load(sys.stdin)["job_id"])')
echo "job=$JOB"
curl -s "$B/api/v1/jobs/$JOB" | head -c 300; echo
curl -s "$B/api/v1/jobs/$JOB/log?offset=0" | head -c 400; echo
# {"bytes":"...","next_offset":N,"done":true|false}
```

5. cancel — cancelling a queued/running job flips it to `cancelled`:

```bash
curl -s -X POST "$B/api/v1/jobs/$JOB/cancel"; echo
# {"id":"<ulid>","status":"cancelled"}
curl -s "$B/api/v1/jobs/$JOB" | python3 -c 'import sys,json; print(json.load(sys.stdin)["status"])'
# cancelled
```

Pages mirror the API: `/discover`, `/installed`, `/updates`, `/queue`,
`/config`, `/graph` (dependency graph of the installed packages, linked from
`/installed`); the full route list is `GET /api/v1/openapi.json`.
Log results in the PR (spec §5).
