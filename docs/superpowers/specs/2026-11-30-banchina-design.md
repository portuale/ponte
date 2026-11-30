# Banchina — Web UI per Portuale + API — Design Spec

- Data: 2026-11-30
- Stato: bozza da rivedere (percorso architectural, approcci e sezioni 1–4 approvati in chat)
- Scope repo: `banchina/` (nuovo), `../portuale` read-only
- Stack deciso: backend Rust `axum` demone root + frontend HTMX server-render (askama), stile UniGetUI
- Pattern: **A con scheletro di C** — thin CLI-wrapper + JobManager in-memory con id stabile (SQLite dopo senza rompere API)

## 1. Intent condiviso

- Utente: persona che vuole installare/gestire pacchetti Gentoo via web, senza terminale.
- UI usata come locale o su rete protetta. Autenticazione fuori perimetro.
- UI gira come utente non-root nel browser; `portuale` deve girare come root → demone root.
- Scope MVP: Completo Gentoo — ricerca/discover, installati, aggiornamenti, install/remove/update, USE/keywords/mask, world, news, depclean/prune, binpkg info, log live, coda operazioni stile UniGetUI.
- `portuale` resta read-only: solo invocato come sottoprocesso, mai linkato come lib.
- Successo: da browser faccio search → dettaglio → install/update/remove → vedo coda + log live → gestisco world/USE base, con errori CLI comprensibili.

## 2. Architettura e componenti

```
browser (non-root) ──HTTP :8080──> banchina-daemon (root, axum)
  ├─ GET / + /static/* (HTMX server-render via askama)
  ├─ /api/v1/* (JSON REST + openapi.json)
  └─ /api/v1/jobs/* + /api/v1/events (SSE log streaming)
         │
         ├─ read path: spawn portuale/sestante read-only
         │   emerge --pretend --json · portageq · sestante eix (cache eix-update)
         │   vdb via portuale vdb / portageq has_version/best_version
         └─ write path: JobManager (tokio, in-memory HashMap)
             Job { id, kind, argv, status, exit_code, log_path }
             → spawn portuale emerge ... → log su /run/banchina/jobs/<id>.log + SSE tail
```

- Un solo binario: `banchina-daemon` serve HTML e API stessa origine → niente CORS/auth.
- Config via env: `BANCHINA_LISTEN` (default `127.0.0.1:8080`), `BANCHINA_PORTUALE_BIN` (default `target/release/portuale` in dev, `/usr/lib/portuale/portuale` in prod), `BANCHINA_MAX_JOBS` (default 1), `BANCHINA_JOB_DIR` (default `/run/banchina/jobs`).
- Systemd: `banchina.service` come root. `eix-update` via timer esterno; UI mostra `eix_cache_mtime` e 409 se cache assente.
- YAGNI espliciti: niente SQLite (solo memoria + file log), niente multi-job parallelo, niente editor USE libero avanzato, niente auth/TLS, niente upload binpkg.

## 3. Definizione API — `/api/v1`

Errori sempre: `{ "error": { "code": "<snake>", "message": "...", "cli_exit"?: 1, "stderr_tail"?: "..." } }`.

### 3.1 Read (sincrone, timeout 30s)

- `GET /health` → `{ ok:true, portuale_version:"...", eix_cache_mtime:"..." }`. Fonte: `portuale --version` + stat cache.
- `GET /packages/search?q=&installed_only=false&limit=50` → `{ items:[{ category, package, versions:[...], installed:[...], description?, homepage? }], count }`. Fonte: `sestante eix` su cache. Se cache assente → 409 `eix_cache_missing` con hint `run eix-update`.
- `GET /packages/{cat}/{pkg}` → `{ cp, available_versions:[...], installed_version?, slot?, repo?, use_flags:[...], keywords:[...], license?... }`. Fonti: eix show + `portageq best_version/has_version` + vdb.
- `GET /installed` → `[{ cp, version, slot, repo, use:[...] }]` (slot/repo restano `null`: eix `--json` non li riporta sulle voci installate, quindi la UI mostra "unknown" invece di valori inventati; `use` è `[]`). Fonte: vdb.
- `GET /updates?deep=true` → `{ entries:[{ category, package, outcome:new|upgrade|downgrade|reinstall|already_installed, version, from_version?, merge_order, new_slot? }], count }`. Fonte: `portuale emerge -puDN @world --json` (solo pretend). Documentare argv esatto per endpoint.
- `GET /world` → `{ atoms:[...] }` (lettura `/var/lib/portage/world`).
- `GET /news` → lista news non lette (fonte: `eselect news` o equivalente portuale se presente, altrimenti lettura dir news; da fissare in implementazione con fallback 501).
- `GET /config/use|keywords|mask?atom=` → lettura `package.use/keywords/mask` rilevante.

### 3.2 Write (sempre async → 202 + job)

- `POST /operations/install { atom, oneshot?, usepkg?, jobs?, load_average? }` → `portuale emerge [--oneshot] [--usepkg] ... <atom>`
- `POST /operations/remove { atom }` → `portuale emerge --unmerge <atom>` (o `--depclean` se flag, da fissare)
- `POST /operations/update { target: "world"|"system"|"<atom>" }` → `portuale emerge -uDN @world|@system|<atom>`
- `POST /operations/depclean { apply:false }` → se `apply:false` ritorna pretend JSON inline (no job); se true crea job `emerge --depclean`
- `POST /operations/sync` → job sync repo (argv esatto da fissare: `emerge --sync` o `emaint sync`)
- `POST /config/world { add?: atom, remove?: atom }`
- `POST /config/use|keywords|mask { atom, value }` → append/remove atomico, mai rewrite libero in MVP
- Ogni POST write ritorna `202 { job_id }`.

### 3.3 Job + log (scheletro C)

- `GET /jobs` → `[{ id, kind, argv:[...], status, exit_code?, created_at }]`
- `GET /jobs/{id}` → dettaglio singolo
- `POST /jobs/{id}/cancel` → SIGTERM poi SIGKILL, `status: cancelled`
- `GET /jobs/{id}/log?offset=0` → `{ bytes, next_offset, done }` (polling fallback)
- `GET /events?job={id}` → SSE `data: <chunk>` tail live
- `GET /openapi.json` → documento OpenAPI statico scritto a mano (scelta MVP fissata: niente utoipa) che elenca tutte le route montate (`/health`, `/api/v1/*`, pagine, `/fragments/*`, `/static/*`).

Validazione: atom whitelisted `^[a-z0-9][a-z0-9+_.-]*/[a-zA-Z0-9+_.-]+(-[0-9][^ ]*)?$` approx + `portage-dep`-compat; `Command` senza shell, args vettorizzati.

## 4. Frontend HTMX

- `GET /` shell + sidebar: Discover / Installate / Aggiornamenti / Coda / Config. CSS vanilla ispirato a UniGetUI (`media/UniGetUI_1..9.png`, `main.webp`), nessun asset copiato.
- `GET /discover?q=` → `hx-get /fragments/search-rows` (da `/api/v1/packages/search`). Riga → `hx-get /fragments/package-detail?cp=` pannello destro con Installa/Rimuovi.
- `GET /installed`, `GET /updates` → frammenti da API omonime. Updates: bottone “Aggiorna tutto” → `POST /operations/update`.
- `GET /queue` → `hx-get /fragments/jobs` polling 2s + log con SSE `/api/v1/events?job=`. Bottoni Cancel/Retry (retry = nuovo job stesso argv).
- `GET /config` → tab world/USE/keywords/news con form add/remove atomici.
- Degradazione: senza JS i form POSTano normalmente e ricaricano; con HTMX swap parziale. Nessuno stato oltre `job_id` in URL/query.

## 5. Data-flow, errori, sicurezza, testing

- Read: `tokio::process::Command` breve, timeout 30s, parse stdout JSON (`pretend/json.rs` come riferimento per `entries`), niente stato.
- Write: valida → inserisci in HashMap → 202 → worker spawn (max 1 di default) → log file → SSE. Crash daemon = job persi (accettato, documentato).
- Errori CLI: exit≠0 → 500 (o 409/422 quando classificabile) con `cli_exit + stderr_tail 4KB` + hint. Validazione fallita → 422 senza spawn.
- Sicurezza: root solo nel demone; niente `sh -c`; atom e flag da allowlist (`jobs`, `load-average`, `oneshot`, `usepkg`); path config fissi; bind localhost default.
- Testing: `cargo test` (parser pretend/eix con fixture, validazione atom, job FSM con fake CLI), `cargo clippy -- -D warnings`, `cargo fmt --check`; 5 probe live manuali: search→detail→pretend update→install --pretend job→cancel, loggate in PR.
- Deploy: `banchina.service` root + `BANCHINA_*` env + `static/`+`templates/` compilati dentro il binario via `include_str!` (scelta fissata: niente rust-embed).

## 6. Open point per il plan (non bloccano la spec)

- argv esatto per sync/news/binpkg (verifica `sestante --help` / `emerge --help` in implementazione).
- scelta template engine (askama vs minijinja) e OpenAPI (utoipa vs json manuale).
- percorso cache eix (`default_file()` in `sestante/src/applets/eix.rs`) e formato `eixdb::read` da riusare o richiamare via CLI.
- `portalue emerge --pretend --json` flag esatta (`--json` vs `--pretend --json`) da confermare con `--help`.

## 7. Non-goal MVP

SQLite persistente, job paralleli, editor testo libero per USE/mask, auth/TLS/OAuth, multi-host, upload binpkg, gestione overlays da UI.
