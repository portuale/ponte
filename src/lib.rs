//! ponte-daemon shared app: router and state used by the binary and tests.
//!
//! `portuale` stays read-only: it is only ever invoked as a subprocess via
//! `PONTE_PORTUALE_BIN`, never linked as a library.

pub mod agent;
pub mod ansi;
pub mod api;
pub mod cache;
pub mod catalog;
pub mod cli;
pub mod config;
pub mod eix;
pub mod events;
pub mod installed;
pub mod jobs;
pub mod logs;
pub mod openapi_stub;
pub mod pages_ops;
pub mod pkgrules;
pub mod pretend;
pub mod profile;
pub mod profile_chain;
pub mod progress;
pub mod sidebar;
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
    /// Cache of slow reads (`/updates` plan), see [`cache`].
    pub cache: cache::ReadCache,
    /// Own cache of the `qlop` reads of `/logs`, validated by `stat`.
    pub logs: logs::LogCache,
    /// Connection settings of the agent and the last probe of it.
    pub agent: std::sync::Arc<agent::AgentLink>,
}

impl AppState {
    /// State with an empty read cache and no file watcher (tests); the
    /// daemon calls [`AppState::start_watcher`] after building it.
    pub fn new(config: Config, jobs: JobManager) -> Self {
        let cache = cache::ReadCache::new();
        // A finished write job changed the system: do not wait for the
        // watcher's poll (backlog P17).
        let on_finish = cache.clone();
        jobs.set_on_finish(move || on_finish.invalidate());
        let agent = std::sync::Arc::new(agent::AgentLink::from_env());
        jobs.set_agent(agent.clone());
        Self {
            config,
            jobs,
            cache,
            logs: logs::LogCache::new(),
            agent,
        }
    }

    /// Use `link` for the agent instead of the `PONTE_AGENT_*` environment
    /// (tests).
    #[must_use]
    pub fn with_agent(mut self, link: agent::AgentLink) -> Self {
        self.agent = std::sync::Arc::new(link);
        self.jobs.set_agent(self.agent.clone());
        self
    }

    /// Recompute the hot reads in the background after every invalidation,
    /// never while a write job runs (backlog P23). `PONTE_EAGER_REFRESH=0`
    /// turns it off; `PONTE_EAGER_*` tune it ([`cache::EagerConfig::from_env`]). Tests do not call it. Needs a tokio runtime.
    pub fn start_eager(&self) {
        if std::env::var("PONTE_EAGER_REFRESH").is_ok_and(|v| v.trim() == "0") {
            return;
        }
        let jobs = self.jobs.clone();
        self.cache
            .spawn_eager(cache::EagerConfig::from_env(), move || jobs.is_active());
    }

    /// Invalidate the read cache whenever the VDB, world, `/etc/portage`,
    /// the eix cache or the repo timestamp change. Needs a tokio runtime.
    pub fn start_watcher(&self) {
        self.start_watcher_every(Duration::from_secs(2));
    }

    /// [`AppState::start_watcher`] with an explicit poll interval (tests).
    pub fn start_watcher_every(&self, interval: Duration) {
        let config = self.config.clone();
        self.cache.spawn_watcher_dyn(
            cache::watch_roots(&self.config),
            move || cache::dynamic_config_roots(&config),
            interval,
        );
    }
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
