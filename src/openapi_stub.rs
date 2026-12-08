//! Static OpenAPI document for `GET /api/v1/openapi.json`.
//!
//! Hand-written stub (spec §6 leaves utoipa-vs-manual open; manual wins
//! for MVP — no new dependencies). It lists every route mounted by the
//! daemon (`lib.rs` `/health`, all `api.rs` `/api/v1/*` routes, all
//! `templates.rs` pages/fragments/`/static/*` routes); the
//! `openapi_lists_every_mounted_route` test pins that coverage.

pub const OPENAPI_JSON: &str = r#"{
  "openapi": "3.0.3",
  "info": {"title": "ponte-daemon", "version": "0.1.0"},
  "paths": {
    "/health": {
      "get": {"summary": "Daemon health: { ok, portuale_version, eix_cache_mtime } (never fails)"}
    },
    "/api/v1/packages/search": {
      "get": {
        "summary": "Search packages via the eix cache; items carry upgrades[] / upgradable (per slot, with package.accept_keywords/unmask/mask applied) and, only when a fresh default update plan is cached, in_plan (bool) for upgradable items",
        "parameters": [
          {"name": "q", "in": "query", "required": true, "schema": {"type": "string"}},
          {"name": "installed_only", "in": "query", "schema": {"type": "boolean", "default": false}},
          {"name": "limit", "in": "query", "schema": {"type": "integer", "default": 50, "minimum": 1, "maximum": 200}}
        ]
      }
    },
    "/api/v1/packages/{cat}/{pkg}": {
      "get": {"summary": "Package detail from eix --exact plus installed version; upgrades[] / upgradable / in_plan as in search"}
    },
    "/api/v1/installed": {
      "get": {"summary": "Installed packages from eix --installed: [{ cp, version, slot, repo, use }]; slot/repo are null (eix --json carries none), use is []"}
    },
    "/api/v1/updates": {
      "get": {
        "summary": "Pending updates from portuale emerge -puDN @world --json: { entries, count }",
        "parameters": [
          {"name": "deep", "in": "query", "schema": {"type": "boolean", "default": true}},
          {"name": "newuse", "in": "query", "schema": {"type": "boolean", "default": true}},
          {"name": "with_bdeps", "in": "query", "schema": {"type": "boolean", "default": false}},
          {"name": "usepkg", "in": "query", "schema": {"type": "boolean", "default": false}},
          {"name": "keep_going", "in": "query", "schema": {"type": "boolean", "default": false}},
          {"name": "extra", "in": "query", "schema": {"type": "string"}, "description": "Free extra arguments, shell-words tokenized and validated; 422 { error: { code: invalid_arg, message, index, token, reason } }"}
        ]
      }
    },
    "/api/v1/world": {
      "get": {"summary": "Atoms in the world file: { atoms }"}
    },
    "/api/v1/news": {
      "get": {"summary": "Unread news items (501 not_supported without a backend): { items, count }"}
    },
    "/api/v1/operations/install": {
      "post": {"summary": "Enqueue portuale emerge <atom> (202 { job_id })"}
    },
    "/api/v1/operations/remove": {
      "post": {"summary": "Enqueue portuale emerge --unmerge <atom> (202 { job_id })"}
    },
    "/api/v1/operations/update": {
      "post": {"summary": "Enqueue portuale emerge -uDN over world/system/atom (202 { job_id }); optional deep, newuse, with_bdeps, usepkg, keep_going, extra (validated, 422 invalid_arg { index, token, reason }), exclude (array or space-separated atoms, passed as --exclude <atom>; 422 invalid_atom)"}
    },
    "/api/v1/operations/depclean": {
      "post": {"summary": "Pretend inline removal JSON (apply:false, 200 { removal, preserved, count }) or enqueue --depclean (202 { job_id })"}
    },
    "/api/v1/operations/sync": {
      "post": {"summary": "Enqueue portuale emerge --sync (202 { job_id })"}
    },
    "/api/v1/config/world": {
      "post": {"summary": "Atomic world-file add/remove (202 done { job_id })"}
    },
    "/api/v1/config/use": {
      "get": {"summary": "Relevant package.use lines (?atom=): { atom, lines, present }"},
      "post": {"summary": "Append (or with remove=true delete) a package.use line (202 done { job_id }, descriptive argv, no spawn)"}
    },
    "/api/v1/config/keywords": {
      "get": {"summary": "Relevant package.accept_keywords lines (?atom=): { atom, lines, present }"},
      "post": {"summary": "Append a package.accept_keywords line (202 done { job_id }, descriptive argv, no spawn)"}
    },
    "/api/v1/config/mask": {
      "get": {"summary": "Relevant package.mask lines (?atom=): { atom, lines, present }"},
      "post": {"summary": "Append a package.mask line (202 done { job_id }, descriptive argv, no spawn)"}
    },
    "/api/v1/config/unmask": {
      "get": {"summary": "Relevant package.unmask lines (?atom=): { atom, lines, present }"}
    },
    "/api/v1/config/make-conf": {
      "get": {"summary": "make.conf variables (file or make.conf/ directory, following source/. lines up to 5 levels deep; `file` is the origin file): { path, present, variables: [{ name, value, file, hidden }], profile: { name, target } | null (make.profile symlink), effective_available, effective: [{ name, value, hidden, from_make_conf, matches_make_conf, source_file?, tokens?: [{ token, from_make_conf }] (USE, FEATURES, L10N, PYTHON_TARGETS, VIDEO_CARDS, INPUT_DEVICES, RUBY_TARGETS only) }] (portageq envvar, fixed variable list) }; secret values are replaced with a placeholder"}
    },
    "/api/v1/clients": {
      "get": {"summary": "List registered remote clients: { clients, count } (never launches commands)"},
      "post": {"summary": "Register a remote client (201 with the client; 422 invalid { error: { code, message, fields: [{ field, message }] } }, 409 duplicate)"}
    },
    "/api/v1/clients/{name}": {
      "get": {"summary": "One registered client by name (404 not_found)"},
      "put": {"summary": "Replace a registered client (404 not_found, 422 invalid, 409 duplicate)"},
      "delete": {"summary": "Delete a registered client (404 not_found)"}
    },
    "/api/v1/jobs": {
      "get": {"summary": "All jobs, oldest first"}
    },
    "/api/v1/jobs/{id}": {
      "get": {"summary": "One job by id"}
    },
    "/api/v1/jobs/{id}/cancel": {
      "post": {"summary": "Cancel a queued or running job"}
    },
    "/api/v1/jobs/{id}/log": {
      "get": {"summary": "Poll the job log (?offset=): { bytes, next_offset, done }"}
    },
    "/api/v1/events": {
      "get": {"summary": "SSE tail of a job log (?job=, ?offset=, 500ms poll)"}
    },
    "/api/v1/openapi.json": {
      "get": {"summary": "This document"}
    },
    "/": {
      "get": {"summary": "Discover page (same as /discover)"}
    },
    "/discover": {
      "get": {"summary": "Discover page, server-rendered (?q= works without JS)"}
    },
    "/installed": {
      "get": {"summary": "Installed packages page"}
    },
    "/updates": {
      "get": {"summary": "Aggiornamenti page: news, summary, options, extra args (?deep=&newuse=&with_bdeps=&usepkg=&keep_going=&extra=&opts=1), full plan table; 422 page on invalid extra"},
      "post": {"summary": "Validate options and start the update job (303 to /queue?job=); 422 page with the inline error under the field"}
    },
    "/updates/sync": {
      "post": {"summary": "Start portuale emerge --sync (303 to /queue?job=)"}
    },
    "/queue": {
      "get": {"summary": "Coda page: active/queued/history jobs, <ponte-log> window (?job=)"}
    },
    "/queue/{id}/cancel": {
      "post": {"summary": "Cancel a job (303 back to /queue?job=)"}
    },
    "/queue/{id}/retry": {
      "post": {"summary": "Re-queue the stored argv of a finished job as a new job (303 to /queue?job=)"}
    },
    "/queue/{id}/log": {
      "get": {"summary": "Raw job log as a text/plain attachment"}
    },
    "/fragments/queue-list": {
      "get": {"summary": "Active/queued/history job list HTML (?job= marks the selection; polled)"}
    },
    "/fragments/queue-job": {
      "get": {"summary": "Job header HTML with status, cancel/retry (?job=; polled while active)"}
    },
    "/config": {
      "get": {"summary": "Configurazione page (?s=world|use|keywords|mask|make-conf|news|files)"}
    },
    "/config/world": {
      "post": {"summary": "Atomic world add/remove through the config API (form add= or remove=), re-renders the page"}
    },
    "/config/use": {
      "post": {"summary": "Atomic package.use line add/remove (form atom=, value=, remove=on), re-renders the page"}
    },
    "/fragments/search-rows": {
      "get": {"summary": "Search result rows HTML (?q=, ?installed_only=, ?limit=)"}
    },
    "/fragments/package-detail": {
      "get": {"summary": "Package detail panel HTML (?cp=) with Installa/Rimuovi forms"}
    },
    "/fragments/jobs": {
      "get": {"summary": "Job list HTML (2s polling, Cancel/Retry buttons)"}
    },
    "/fragments/installed-rows": {
      "get": {"summary": "Installed rows HTML"}
    },
    "/fragments/config-effective": {
      "get": {"summary": "make.conf tab effective-values block HTML (polled while computing)"}
    },
    "/tools": {
      "get": {"summary": "Strumenti (sestante applets) page"}
    },
    "/tools/{slug}": {
      "get": {"summary": "Read-only sestante applet page; ?arg=&flag=&run=1 runs it inline"}
    },
    "/tools/{slug}/job": {
      "post": {"summary": "Enqueue a long applet (qcheck, revdep-rebuild -p) as a job; 303 to /queue?job="}
    },
    "/api/v1/tools/{slug}": {
      "get": {"summary": "Run a short read-only applet (?arg=&flag=): {command, exit, stdout, stderr_tail}"}
    },
    "/logs": {
      "get": {"summary": "Log page; ?s=elog|build|emerge. elog: ?level=all|warn|error|qa&q=&page=; emerge: ?flag=&atom="}
    },
    "/logs/elog": {
      "get": {"summary": "Elog message viewer: ?cpv=cat/pf&date=YYYYMMDD-HHMMSS"}
    },
    "/logs/build": {
      "get": {"summary": "Build log viewer: ?f=<file name>&all=1&q=; tail by default"}
    },
    "/api/v1/logs/elog": {
      "get": {"summary": "Elog listing from sestante elogv --json: { total, page, per_page, items: [{ cpv, date, counts }] }; ?level=&q=&page=; 422 invalid_arg"}
    },
    "/api/v1/logs/build": {
      "get": {"summary": "Build logs, newest first: { total, items: [{ name, cpv, date, size }] }"}
    },
    "/shell": {
      "get": {"summary": "Terminale page (xterm, agent not yet available)"}
    },
    "/fragments/sidebar-status": {
      "get": {"summary": "Sidebar status HTML (eix cache mtime, last sync from timestamp.chk; polled)"}
    },
    "/fragments/queue-dock": {
      "get": {"summary": "Queue dock HTML (bottom bar, polled)"}
    },
    "/static/ponte.js": {
      "get": {"summary": "App island ES module (ponte-log, polling)"}
    },
    "/static/xterm.js": {
      "get": {"summary": "Vendored xterm.js (terminal page only)"}
    },
    "/static/xterm.css": {
      "get": {"summary": "Vendored xterm stylesheet (terminal page only)"}
    },
    "/static/xterm-addon-fit.js": {
      "get": {"summary": "Vendored xterm fit addon"}
    },
    "/static/xterm-addon-webgl.js": {
      "get": {"summary": "Vendored xterm WebGL addon"}
    },
    "/static/style.css": {
      "get": {"summary": "Embedded stylesheet (include_str!, same-origin)"}
    },
    "/static/htmx.min.js": {
      "get": {"summary": "Vendored htmx JS (include_str!, same-origin, no CDN)"}
    },
    "/static/htmx-ext-sse.js": {
      "get": {"summary": "Vendored htmx SSE extension JS (include_str!, same-origin, no CDN)"}
    }
  }
}"#;
