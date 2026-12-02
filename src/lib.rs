//! ponte-daemon shared app: router and state used by the binary and tests.
//!
//! `portuale` stays read-only: it is only ever invoked as a subprocess via
//! `PONTE_PORTUALE_BIN`, never linked as a library.

pub mod ansi;
pub mod api;
pub mod catalog;
pub mod cli;
pub mod config;
pub mod eix;
pub mod events;
pub mod jobs;
pub mod logs;
pub mod openapi_stub;
pub mod pages_ops;
pub mod pretend;
pub mod templates;
pub mod tools;
pub mod update_plan;
pub mod validate;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::{Json, Router, extract::State, routing::get};
use serde_json::{Value, json};

use config::Config;
use jobs::JobManager;

/// Shared axum state: config plus the write-path `JobManager`.
#[derive(Debug, Clone)]
pub struct AppState {
    pub config: Config,
    pub jobs: JobManager,
}

/// Build the daemon router. Pages, fragments, and `/static/*` are served
/// by [`templates::router`] on the same origin (no CORS/auth).
pub fn app(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .merge(api::router(state.clone()))
        .merge(templates::router(state.clone()))
        .merge(pages_ops::router())
        .merge(tools::router())
        .merge(logs::router())
        .with_state(state)
}

/// `GET /health` — never fails: an unreadable `portuale` binary or a
/// missing eix cache degrades to `"unknown"`/`null`, never a 500.
async fn health(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "portuale_version": portuale_version(&state.config.portuale_bin).await,
        "eix_cache_mtime": eix_cache_mtime(&state.config),
    }))
}

// Portuale: crates/portuale/src/main.rs, `is_help_or_version` —
// `--version` never touches the installed database, so it is safe to run
// on every health check.
async fn portuale_version(bin: &str) -> String {
    let run = tokio::process::Command::new(bin).arg("--version").output();
    match tokio::time::timeout(Duration::from_secs(5), run).await {
        Ok(Ok(out)) if out.status.success() => match String::from_utf8_lossy(&out.stdout)
            .lines()
            .next()
            .map(str::trim)
        {
            Some(line) if !line.is_empty() => line.to_owned(),
            _ => "unknown".to_owned(),
        },
        _ => "unknown".to_owned(),
    }
}

/// mtime of the eix cache as seconds since the epoch, or `None` when the
/// cache is absent/unreadable.
fn eix_cache_mtime(config: &Config) -> Option<String> {
    let mtime: SystemTime = std::fs::metadata(config.eix_cache())
        .ok()?
        .modified()
        .ok()?;
    mtime
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs().to_string())
}
