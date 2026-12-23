//! ponte-daemon shared app: router and state used by the binary and tests.
//!
//! `portuale` stays read-only: it is only ever invoked as a subprocess via
//! `PONTE_PORTUALE_BIN`, never linked as a library.

pub mod agent;
pub mod ansi;
pub mod api;
pub mod batches;
pub mod cache;
pub mod catalog;
pub mod cli;
pub mod client_check;
pub mod client_installed;
pub mod client_ledger;
pub mod client_preview;
pub mod clients;
pub mod config;
pub mod depgraph;
pub mod eix;
pub mod events;
pub mod i18n;
pub mod installed;
pub mod jobs;
pub mod ledger;
pub mod logs;
pub mod maintenance;
pub mod openapi_stub;
pub mod pages_clients;
pub mod pages_ops;
pub mod pages_removal;
pub mod pkgrules;
pub mod pretend;
pub mod profile;
pub mod profile_chain;
pub mod progress;
pub mod remote;
pub mod remote_diag;
pub mod sidebar;
pub mod templates;
pub mod terminal;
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
    /// Registro dei client remoti su file (P52).
    pub clients: clients::ClientStore,
    /// Gestore dei lotti multi-host (P55).
    pub batches: batches::BatchManager,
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
        // Un job finito invalida la cache, applica «ferma il lotto al
        // primo errore» e registra le verifiche finite (`client-check`):
        // un solo aggancio per tutti e tre.
        let batches = batches::BatchManager::new(jobs.clone(), config.batches_dir());
        let clients = clients::ClientStore::open(config.clients_file.clone());
        let cache_hook = cache.clone();
        let batches_hook = batches.clone();
        let jobs_hook = jobs.clone();
        let clients_hook = clients.clone();
        jobs.set_on_finish(move || {
            cache_hook.invalidate();
            batches_hook.handle_finish();
            crate::client_check::record_finished(&jobs_hook, &clients_hook);
        });
        let agent = std::sync::Arc::new(agent::AgentLink::from_env());
        jobs.set_agent(agent.clone());
        // Multi-agent production path (S43): `PONTE_AGENTS` names extra
        // agents besides the legacy `default` one. When the registry is
        // non-empty it replaces the single entry above, so `agent_names`
        // sees every configured agent; a list error keeps the single
        // `default` entry (never a panic in the daemon). `state.agent`
        // always stays the legacy `default` link on purpose: the single
        // sidebar row for one named agent comes from `agent_snapshot()`
        // (`src/sidebar.rs`), so `state.agent.route()` and the
        // `default` lane (`link_for(None)`) always agree.
        match crate::agent::link::AgentRegistry::from_env() {
            Ok(registry) if !registry.is_empty() => {
                jobs.set_agents(registry);
            }
            // Nothing configured: keep the single `default` entry above.
            Ok(_) => {}
            // An invalid `PONTE_AGENTS` list never panics the daemon: keep
            // the single `default` entry and say why on stderr.
            Err(why) => {
                eprintln!("ponte: {why}; using the single default agent");
            }
        }
        Self {
            config,
            jobs,
            clients,
            batches,
            cache,
            logs: logs::LogCache::new(),
            agent,
        }
    }

    /// `argv` is `<portuale> emerge ...` for a `--pretend` read: when jobs run
    /// on the agent, which adds `--ignore-default-opts` to every `emerge`, the
    /// preview gets the same flag, so `EMERGE_DEFAULT_OPTS` from `make.conf`
    /// changes neither the plan nor the run, and both stay the same.
    #[must_use]
    pub fn for_agent_parity(&self, mut argv: Vec<String>) -> Vec<String> {
        let on_agent = matches!(self.agent.route(), Ok(Some(_)));
        if on_agent && argv.get(1).is_some_and(|a| a == "emerge") {
            argv.insert(2, "--ignore-default-opts".to_owned());
        }
        argv
    }

    /// Use `link` for the agent instead of the `PONTE_AGENT_*` environment
    /// (tests).
    #[must_use]
    pub fn with_agent(mut self, link: agent::AgentLink) -> Self {
        self.agent = std::sync::Arc::new(link);
        self.jobs.set_agent(self.agent.clone());
        self
    }

    /// Sorted names of the configured agents (S43: queue, dock and sidebar
    /// show the name only when more than one is configured).
    pub fn agent_names(&self) -> Vec<String> {
        self.jobs.agent_names()
    }

    /// Snapshot of the configured agents as `(name, link)` pairs, sorted
    /// by name (S43: the sidebar renders one row per agent from it).
    /// Read-only: never starts a job.
    pub fn agent_snapshot(&self) -> Vec<(String, std::sync::Arc<agent::AgentLink>)> {
        self.jobs.agent_snapshot()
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
        .merge(pages_clients::router())
        .merge(pages_removal::routes())
        .merge(terminal::router())
        .merge(depgraph::router())
        .merge(tools::router())
        .merge(maintenance::router())
        .merge(logs::router())
        .layer(axum::middleware::from_fn(i18n::layer))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AgentConfig;

    fn argv(words: &[&str]) -> Vec<String> {
        words.iter().map(ToString::to_string).collect()
    }

    fn state(agent: AgentConfig) -> AppState {
        let dir = std::env::temp_dir().join(format!("ponte-lib-unit-{}", std::process::id()));
        AppState::new(config::Config::from_env(), jobs::JobManager::new(dir, 1))
            .with_agent(agent::AgentLink::from_config(&agent))
    }

    #[test]
    fn previews_ignore_default_opts_only_when_jobs_run_on_the_agent() {
        let preview = argv(&["/p", "emerge", "-puDN", "@world", "--json"]);
        let local = state(AgentConfig::default());
        assert_eq!(local.for_agent_parity(preview.clone()), preview);

        let on_agent = state(AgentConfig {
            socket: Some("/run/portuale/agent.sock".into()),
            ..AgentConfig::default()
        });
        assert_eq!(
            on_agent.for_agent_parity(preview),
            argv(&[
                "/p",
                "emerge",
                "--ignore-default-opts",
                "-puDN",
                "@world",
                "--json"
            ])
        );
        // Not an `emerge`: left alone.
        let other = argv(&["/p", "portageq", "envvar", "ARCH"]);
        assert_eq!(on_agent.for_agent_parity(other.clone()), other);
    }
}
