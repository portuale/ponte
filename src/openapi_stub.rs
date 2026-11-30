//! Static OpenAPI document for `GET /api/v1/openapi.json`.
//!
//! Hand-written stub (spec §6 leaves utoipa-vs-manual open; manual wins
//! for MVP — no new dependencies). It must stay in sync with the routes
//! mounted in `api.rs`; `tests/read_api.rs::openapi_is_served` pins the
//! key paths.

pub const OPENAPI_JSON: &str = r#"{
  "openapi": "3.0.3",
  "info": {"title": "banchina-daemon", "version": "0.1.0"},
  "paths": {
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
      "get": {"summary": "Installed packages from eix --installed"}
    },
    "/api/v1/updates": {
      "get": {
        "summary": "Pending updates from portuale emerge -puDN @world --json",
        "parameters": [
          {"name": "deep", "in": "query", "schema": {"type": "boolean", "default": true}}
        ]
      }
    },
    "/api/v1/world": {
      "get": {"summary": "Atoms in the world file"}
    },
    "/api/v1/news": {
      "get": {"summary": "Unread news items (501 not_supported without a backend)"}
    },
    "/api/v1/operations/install": {
      "post": {"summary": "Enqueue portuale emerge <atom> (202 job)"}
    },
    "/api/v1/operations/remove": {
      "post": {"summary": "Enqueue portuale emerge --unmerge <atom> (202 job)"}
    },
    "/api/v1/operations/update": {
      "post": {"summary": "Enqueue portuale emerge -uDN over world/system/atom (202 job)"}
    },
    "/api/v1/operations/depclean": {
      "post": {"summary": "Pretend inline removal JSON (apply:false) or enqueue --depclean (202 job)"}
    },
    "/api/v1/operations/sync": {
      "post": {"summary": "Enqueue portuale emerge --sync (202 job)"}
    },
    "/api/v1/config/world": {
      "post": {"summary": "Atomic world-file add/remove (202 done job)"}
    },
    "/api/v1/config/use": {
      "get": {"summary": "Relevant package.use lines (?atom=)"},
      "post": {"summary": "Append a package.use line (202 done job, descriptive argv, no spawn)"}
    },
    "/api/v1/config/keywords": {
      "get": {"summary": "Relevant package.keywords lines (?atom=)"},
      "post": {"summary": "Append a package.keywords line (202 done job, descriptive argv, no spawn)"}
    },
    "/api/v1/config/mask": {
      "get": {"summary": "Relevant package.mask lines (?atom=)"},
      "post": {"summary": "Append a package.mask line (202 done job, descriptive argv, no spawn)"}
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
      "get": {"summary": "Poll the job log ({ bytes, next_offset, done })"}
    },
    "/api/v1/events": {
      "get": {"summary": "SSE tail of a job log (?job=, 500ms poll)"}
    },
    "/api/v1/openapi.json": {
      "get": {"summary": "This document"}
    }
  }
}"#;
