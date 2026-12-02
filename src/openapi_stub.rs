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
        "summary": "Search packages via the eix cache",
        "parameters": [
          {"name": "q", "in": "query", "required": true, "schema": {"type": "string"}},
          {"name": "installed_only", "in": "query", "schema": {"type": "boolean", "default": false}},
          {"name": "limit", "in": "query", "schema": {"type": "integer", "default": 50, "minimum": 1, "maximum": 200}}
        ]
      }
    },
    "/api/v1/packages/{cat}/{pkg}": {
      "get": {"summary": "Package detail from eix --exact plus installed version"}
    },
    "/api/v1/installed": {
      "get": {"summary": "Installed packages from eix --installed: [{ cp, version, slot, repo, use }]; slot/repo are null (eix --json carries none), use is []"}
    },
    "/api/v1/updates": {
      "get": {
        "summary": "Pending updates from portuale emerge -puDN @world --json: { entries, count }",
        "parameters": [
          {"name": "deep", "in": "query", "schema": {"type": "boolean", "default": true}}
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
      "post": {"summary": "Enqueue portuale emerge -uDN over world/system/atom (202 { job_id })"}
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
      "get": {"summary": "Relevant package.use lines (?atom=): { atom, lines }"},
      "post": {"summary": "Append a package.use line (202 done { job_id }, descriptive argv, no spawn)"}
    },
    "/api/v1/config/keywords": {
      "get": {"summary": "Relevant package.keywords lines (?atom=): { atom, lines }"},
      "post": {"summary": "Append a package.keywords line (202 done { job_id }, descriptive argv, no spawn)"}
    },
    "/api/v1/config/mask": {
      "get": {"summary": "Relevant package.mask lines (?atom=): { atom, lines }"},
      "post": {"summary": "Append a package.mask line (202 done { job_id }, descriptive argv, no spawn)"}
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
      "get": {"summary": "Pending updates page"}
    },
    "/queue": {
      "get": {"summary": "Job queue page (?job= shows the log tail)"}
    },
    "/config": {
      "get": {"summary": "World/USE/keywords/mask/news config page"}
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
    "/fragments/updates-rows": {
      "get": {"summary": "Updates rows HTML"}
    },
    "/tools": {
      "get": {"summary": "Strumenti (sestante applets) page"}
    },
    "/shell": {
      "get": {"summary": "Terminale page (xterm, agent not yet available)"}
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
