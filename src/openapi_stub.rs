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
    "/api/v1/openapi.json": {
      "get": {"summary": "This document"}
    }
  }
}"#;
