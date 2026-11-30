//! Read API: `GET /api/v1/*` handlers over the read-only CLIs.
//!
//! Argv pins (verified against the real CLIs, never invented):
//! - search: `sestante eix --json <q>` (`crates/sestante/src/applets/eix.rs`
//!   KNOWN usage; `--json` selects `Output::Json` in `common.rs`, one JSON
//!   object per line). `-S` (description match) exists but the default
//!   name match is what the UI sends.
//! - installed: `sestante eix --json --installed` (`-I` filters to packages
//!   with installed versions, `only_installed` in `eix.rs`). There is no
//!   `portuale vdb` list command (`vdb_cmd.rs`: convert/verify/status/sweep
//!   only) and `portuale portageq` implements just `has_version`/
//!   `best_version` (`portageq.rs` USAGE), so eix is the list source.
//! - detail: `sestante eix --json --exact <cp>` (`-e` selects `Kind::Exact`).
//! - updates: `portuale emerge -puDN @world --json` (`-puDN`: pretend,
//!   update, deep, newuse; `--json` dumps the resolved graph — see the pin
//!   in `pretend.rs`); parsed with `pretend::parse_entries`. `deep=false`
//!   drops the `-D` flag.
//! - world: plain read of `$BANCHINA_WORLD_FILE` or `/var/lib/portage/world`.
//!
//! Every read carries the 30 s timeout via [`READ_TIMEOUT_MS`]. CLI
//! failures surface as `{ error: { code, message, cli_exit?, stderr_tail? } }`
//! with `stderr_tail` capped at the last 4 KiB.

use std::collections::HashMap;
use std::env;
use std::path::PathBuf;

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    routing::get,
};
use serde_json::{Value, json};

use crate::{AppState, cli, config::Config, eix, openapi_stub, pretend, validate};

/// Timeout for every read subprocess (spec §5: 30 s).
pub const READ_TIMEOUT_MS: u64 = 30_000;

/// Cap for `stderr_tail` in the error shape (spec §5: 4 KiB).
pub const STDERR_TAIL_BYTES: usize = 4096;

pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/api/v1/packages/search", get(search))
        .route("/api/v1/packages/{cat}/{pkg}", get(detail))
        .route("/api/v1/installed", get(installed))
        .route("/api/v1/updates", get(updates))
        .route("/api/v1/world", get(world))
        .route("/api/v1/openapi.json", get(openapi))
        .with_state(state)
}

fn error(code: &str, message: String, status: StatusCode) -> (StatusCode, Json<Value>) {
    (
        status,
        Json(json!({ "error": { "code": code, "message": message } })),
    )
}

/// CLI failure shape: snake code plus exit status and the last 4 KiB of stderr.
fn cli_error(code: &str, exit: i32, stderr: &str) -> (StatusCode, Json<Value>) {
    let bytes = stderr.as_bytes();
    let cut = bytes.len().saturating_sub(STDERR_TAIL_BYTES);
    let tail = String::from_utf8_lossy(&bytes[cut..]).into_owned();
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": {
            "code": code,
            "message": format!("portuale CLI failed with exit {exit}"),
            "cli_exit": exit,
            "stderr_tail": tail,
        } })),
    )
}

fn cli_spawn_error(e: cli::CliError) -> (StatusCode, Json<Value>) {
    error(
        "cli_error",
        e.to_string(),
        StatusCode::INTERNAL_SERVER_ERROR,
    )
}

/// `sestante` binary: `$BANCHINA_SESTANTE_BIN` wins, else the `sestante`
/// sibling next to the configured `portuale` binary (both ship together),
/// else a PATH lookup.
fn sestante_bin(config: &Config) -> String {
    if let Ok(v) = env::var("BANCHINA_SESTANTE_BIN")
        && !v.is_empty()
    {
        return v;
    }
    let sibling = PathBuf::from(&config.portuale_bin)
        .parent()
        .map(|dir| dir.join("sestante").to_string_lossy().into_owned());
    sibling.unwrap_or_else(|| "sestante".to_owned())
}

/// 409 when the eix cache is absent/unreadable (spec §2: UI shows
/// `eix_cache_mtime` and hints `run eix-update`).
fn require_eix_cache(config: &Config) -> Result<(), (StatusCode, Json<Value>)> {
    if std::fs::metadata(config.eix_cache()).is_ok() {
        return Ok(());
    }
    Err(error(
        "eix_cache_missing",
        "eix cache is missing; run eix-update".to_owned(),
        StatusCode::CONFLICT,
    ))
}

/// World file: `$BANCHINA_WORLD_FILE` override (tests) or the host default.
fn world_file() -> PathBuf {
    env::var("BANCHINA_WORLD_FILE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/var/lib/portage/world"))
}

/// `GET /api/v1/packages/search?q=&installed_only=false&limit=50`.
async fn search(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    let q = params.get("q").map(String::as_str).unwrap_or("");
    if q.trim().is_empty() {
        return error(
            "missing_query",
            "query param ?q= is required".to_owned(),
            StatusCode::UNPROCESSABLE_ENTITY,
        );
    }
    if let Err(e) = require_eix_cache(&state.config) {
        return e;
    }
    let installed_only = params
        .get("installed_only")
        .is_some_and(|v| v == "true" || v == "1");
    let limit = eix::clamp_limit(params.get("limit").map(String::as_str));
    let argv = vec![
        sestante_bin(&state.config),
        "eix".to_owned(),
        "--json".to_owned(),
        q.to_owned(),
    ];
    let out = match cli::run_read(&argv, READ_TIMEOUT_MS).await {
        Ok(out) => out,
        Err(e) => return cli_spawn_error(e),
    };
    if out.exit != 0 {
        return cli_error("eix_failed", out.exit, &out.stderr);
    }
    let mut items = match eix::parse_search(&out.stdout) {
        Ok(items) => items,
        Err(e) => {
            return error(
                "eix_parse_error",
                format!("cannot parse sestante eix --json output: {e}"),
                StatusCode::INTERNAL_SERVER_ERROR,
            );
        }
    };
    if installed_only {
        items.retain(|item| !item.installed.is_empty());
    }
    items.truncate(limit);
    (
        StatusCode::OK,
        Json(json!({ "items": items, "count": items.len() })),
    )
}

/// `GET /api/v1/packages/{cat}/{pkg}`.
async fn detail(
    State(state): State<AppState>,
    Path((cat, pkg)): Path<(String, String)>,
) -> (StatusCode, Json<Value>) {
    let cp = format!("{cat}/{pkg}");
    if let Err(e) = validate::validate_atom(&cp) {
        return error("invalid_atom", e, StatusCode::UNPROCESSABLE_ENTITY);
    }
    if let Err(e) = require_eix_cache(&state.config) {
        return e;
    }
    let argv = vec![
        sestante_bin(&state.config),
        "eix".to_owned(),
        "--json".to_owned(),
        "--exact".to_owned(),
        cp.clone(),
    ];
    let out = match cli::run_read(&argv, READ_TIMEOUT_MS).await {
        Ok(out) => out,
        Err(e) => return cli_spawn_error(e),
    };
    if out.exit != 0 {
        return cli_error("eix_failed", out.exit, &out.stderr);
    }
    match eix::parse_detail(&out.stdout, &cp) {
        Ok(d) => (
            StatusCode::OK,
            Json(serde_json::to_value(d).unwrap_or(Value::Null)),
        ),
        // Empty output means no `--exact` hit; a non-empty unparseable
        // line is corrupt eix output, not a missing package.
        Err(_) if out.stdout.trim().is_empty() => error(
            "package_not_found",
            format!("package not found: {cp}"),
            StatusCode::NOT_FOUND,
        ),
        Err(e) => error(
            "eix_parse_error",
            format!("cannot parse sestante eix --json output: {e}"),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `GET /api/v1/installed`: `{cp, version, slot, repo, use}` per package.
/// Only `cp`/`version` are filled: eix `--json` carries no slot/repo on
/// the installed entries and no USE data (that would need the installed
/// database behind `portageq`, which offers no list command). The nulls
/// stay null rather than guessed so the UI can show "unknown".
async fn installed(State(state): State<AppState>) -> (StatusCode, Json<Value>) {
    if let Err(e) = require_eix_cache(&state.config) {
        return e;
    }
    let argv = vec![
        sestante_bin(&state.config),
        "eix".to_owned(),
        "--json".to_owned(),
        "--installed".to_owned(),
    ];
    let out = match cli::run_read(&argv, READ_TIMEOUT_MS).await {
        Ok(out) => out,
        Err(e) => return cli_spawn_error(e),
    };
    if out.exit != 0 {
        return cli_error("eix_failed", out.exit, &out.stderr);
    }
    let items = match eix::parse_search(&out.stdout) {
        Ok(items) => items,
        Err(e) => {
            return error(
                "eix_parse_error",
                format!("cannot parse sestante eix --json output: {e}"),
                StatusCode::INTERNAL_SERVER_ERROR,
            );
        }
    };
    let list: Vec<Value> = items
        .into_iter()
        .map(|item| {
            json!({
                "cp": format!("{}/{}", item.category, item.package),
                "version": item.installed.first(),
                "slot": null,
                "repo": null,
                "use": [],
            })
        })
        .collect();
    (StatusCode::OK, Json(Value::Array(list)))
}

/// `GET /api/v1/updates?deep=true`: pretend-merge `@world` and serve the
/// parsed entries. `deep=false` drops `-D` from the pinned argv.
async fn updates(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    let deep = params.get("deep").is_none_or(|v| v != "false");
    // Pinned argv: `portuale emerge -puDN @world --json` (`deep=false`
    // drops `-D`, the emerge deep flag).
    let flags = if deep { "-puDN" } else { "-puN" };
    let argv = vec![
        state.config.portuale_bin.clone(),
        "emerge".to_owned(),
        flags.to_owned(),
        "@world".to_owned(),
        "--json".to_owned(),
    ];
    let out = match cli::run_read(&argv, READ_TIMEOUT_MS).await {
        Ok(out) => out,
        Err(e) => return cli_spawn_error(e),
    };
    if out.exit != 0 {
        return cli_error("pretend_failed", out.exit, &out.stderr);
    }
    match pretend::parse_entries(&out.stdout) {
        Ok(entries) => (
            StatusCode::OK,
            Json(json!({ "entries": entries, "count": entries.len() })),
        ),
        Err(e) => error(
            "pretend_parse_error",
            format!("cannot parse emerge --json output: {e}"),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

/// `GET /api/v1/world`: atoms in the world file (blank lines and `#`
/// comments skipped). No state needed; kept as a plain handler.
async fn world() -> (StatusCode, Json<Value>) {
    let path = world_file();
    let content = match std::fs::read_to_string(&path) {
        Ok(content) => content,
        Err(e) => {
            return error(
                "world_unreadable",
                format!("cannot read {}: {e}", path.display()),
                StatusCode::INTERNAL_SERVER_ERROR,
            );
        }
    };
    let atoms: Vec<&str> = content
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect();
    (StatusCode::OK, Json(json!({ "atoms": atoms })))
}

/// `GET /api/v1/openapi.json`: the static stub document. No state needed.
async fn openapi() -> (StatusCode, Json<Value>) {
    match serde_json::from_str(openapi_stub::OPENAPI_JSON) {
        Ok(doc) => (StatusCode::OK, Json(doc)),
        Err(e) => error(
            "openapi_broken",
            format!("bundled openapi stub is invalid: {e}"),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}
